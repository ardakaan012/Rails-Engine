//! glTF 2.0 importer (`.gltf` with embedded base64 or external buffers, and
//! binary `.glb`). Walks the default scene, applies node transforms and
//! flattens every triangle primitive into one `Mesh`: positions, normals
//! (or flat), `COLOR_0` × material `baseColorFactor`, `TEXCOORD_0`.
//!
//! [`import_model`] also reads skins (one skeleton made of every joint, with
//! `JOINTS_0`/`WEIGHTS_0` per vertex; skinned vertices stay in bind space)
//! and animations (translation/rotation/scale of joints; STEP and LINEAR,
//! CUBICSPLINE keys are read as LINEAR). Morph targets are not supported.
//!
//! Materials: `baseColorFactor` is baked into the vertex colors (so a model
//! looks right without any material file). [`Model::parts`] says which
//! triangles use which glTF material, [`Model::materials`] what those are
//! (textures name an image), and [`read_images`] gets the image bytes (the
//! editor turns them into PNG files and `.rmat` materials).

use crate::value::{parse_json, Value};
use rail_math::{Mat4, Quat, Vec3, Vec4};
use rail_render::{skin_mesh, Bone, Clip, Interp, Mesh, Skeleton, SkinWeights, Track, TrackProp, Trs, Vertex};

/// A model with its skeleton and animations.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Static parts in model space; skinned parts in bind space with
    /// `mesh.skin` weights for `skeleton`.
    pub mesh: Mesh,
    pub skeleton: Option<Skeleton>,
    pub clips: Vec<Clip>,
    /// Index ranges of `mesh.indices` per glTF material, in order, covering
    /// every index (adjacent primitives with the same material share one).
    pub parts: Vec<ModelPart>,
    /// The file's materials (`ModelPart::material` indexes this).
    pub materials: Vec<ModelMaterial>,
}

/// Triangles `mesh.indices[first..first + count]` use glTF material `material`
/// (None: the primitive had no material).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelPart {
    pub first: u32,
    pub count: u32,
    pub material: Option<usize>,
}

/// How see-through a glTF material is (`alphaMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AlphaMode {
    #[default]
    Opaque,
    /// Pixels under `cutoff` alpha are not drawn.
    Mask(f32),
    Blend,
}

/// A glTF material (metallic-roughness), with textures as image indices
/// (see [`read_images`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ModelMaterial {
    pub name: String,
    /// `baseColorFactor` (already in the vertex colors; RGBA).
    pub base_color: [f32; 4],
    pub base_texture: Option<usize>,
    pub normal_texture: Option<usize>,
    /// `normalTexture.scale`.
    pub normal_scale: f32,
    pub emissive: Vec3,
    pub emissive_texture: Option<usize>,
    pub metallic: f32,
    pub roughness: f32,
    /// `metallicRoughnessTexture` (green: roughness, blue: metallic).
    pub metal_rough_texture: Option<usize>,
    /// `occlusionTexture` (red) and its `strength`.
    pub occlusion_texture: Option<usize>,
    pub occlusion_strength: f32,
    pub alpha: AlphaMode,
    pub double_sided: bool,
}

impl Default for ModelMaterial {
    fn default() -> Self {
        ModelMaterial {
            name: String::new(),
            base_color: [1.0; 4],
            base_texture: None,
            normal_texture: None,
            normal_scale: 1.0,
            emissive: Vec3::ZERO,
            emissive_texture: None,
            metallic: 1.0,
            roughness: 1.0,
            metal_rough_texture: None,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            alpha: AlphaMode::Opaque,
            double_sided: false,
        }
    }
}

/// An image of a glTF file: name (may be empty), MIME type
/// (`image/png`, `image/jpeg`, ...; guessed from the bytes when missing)
/// and the encoded bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelImage {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

impl Model {
    /// The mesh in the skeleton's rest pose, without weights (what a plain
    /// MeshInstance shows).
    pub fn rest_mesh(&self) -> Mesh {
        match &self.skeleton {
            Some(sk) if !self.mesh.skin.is_empty() => {
                let mut pal = Vec::new();
                sk.palette(&sk.rest_pose(), &mut pal);
                let mut out = Mesh::new();
                skin_mesh(&self.mesh, &pal, &mut out);
                out
            }
            _ => {
                let mut m = self.mesh.clone();
                m.skin.clear();
                m
            }
        }
    }
}

struct Doc<'a> {
    json: Value,
    buffers: Vec<std::borrow::Cow<'a, [u8]>>,
    /// Per skin: joint index → bone index in the model's skeleton.
    skins: Vec<Vec<usize>>,
}

fn base64(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut n) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return Err("gltf: bad base64".into()),
        } as u32;
        acc = acc << 6 | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
        }
    }
    Ok(out)
}

/// Import from bytes. `external` resolves relative buffer URIs (`None` to refuse).
pub fn import(data: &[u8], external: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<Mesh, String> {
    Ok(import_model(data, external)?.rest_mesh())
}

/// The JSON and the buffers of a glTF file.
fn read_doc<'a>(data: &'a [u8], external: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<Doc<'a>, String> {
    let (json, bin): (&[u8], Option<&[u8]>) = if data.starts_with(b"glTF") {
        if data.len() < 20 {
            return Err("glb: truncated".into());
        }
        let rd = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]) as usize;
        if rd(4) != 2 {
            return Err("glb: only version 2 is supported".into());
        }
        let jl = rd(12);
        let json = data.get(20..20 + jl).ok_or("glb: truncated JSON chunk")?;
        let mut bin = None;
        let p = 20 + jl;
        if p + 8 <= data.len() && &data[p + 4..p + 8] == b"BIN\0" {
            bin = Some(data.get(p + 8..p + 8 + rd(p)).ok_or("glb: truncated BIN chunk")?);
        }
        (json, bin)
    } else {
        (data, None)
    };
    let json = parse_json(json).map_err(|e| format!("gltf JSON {e}"))?;
    let mut buffers = Vec::new();
    for (i, b) in json.get("buffers").map(|b| b.items()).unwrap_or(&[]).iter().enumerate() {
        let bytes: std::borrow::Cow<[u8]> = match b.get("uri").and_then(|u| u.as_str()) {
            Some(uri) if uri.starts_with("data:") => {
                let (_, b64) = uri.split_once(";base64,").ok_or("gltf: unsupported data URI")?;
                base64(b64)?.into()
            }
            Some(uri) => external(uri).ok_or_else(|| format!("gltf: cannot read buffer '{uri}'"))?.into(),
            None if i == 0 => bin.ok_or("gltf: buffer 0 has no uri and no GLB BIN chunk")?.into(),
            None => return Err("gltf: buffer without uri".into()),
        };
        buffers.push(bytes);
    }
    Ok(Doc { json, buffers, skins: Vec::new() })
}

/// Import mesh, skeleton and animations from bytes.
pub fn import_model(data: &[u8], external: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<Model, String> {
    let mut doc = read_doc(data, external)?;
    let mut mesh = Mesh::new();
    let mut parts: Vec<ModelPart> = Vec::new();
    let scene_idx = doc.json.get("scene").and_then(|v| v.as_usize()).unwrap_or(0);
    let roots: Vec<usize> = match doc.json.get("scenes").map(|s| s.items()).and_then(|s| s.get(scene_idx)) {
        Some(sc) => sc.get("nodes").map(|n| n.items().iter().filter_map(|v| v.as_usize()).collect()).unwrap_or_default(),
        // No scenes: every node is treated as a root.
        None => (0..doc.json.get("nodes").map(|n| n.items().len()).unwrap_or(0)).collect(),
    };
    let tree = NodeTree::build(&doc, &roots)?;
    let skeleton = read_skeleton(&mut doc, &tree)?;
    for r in &roots {
        walk(&doc, *r, Mat4::IDENTITY, &mut mesh, &mut parts, 0)?;
    }
    if mesh.indices.is_empty() {
        return Err("gltf: no triangles found".into());
    }
    // Some parts had TANGENT and some not: make them all.
    if !mesh.tangents.is_empty() && (mesh.tangents.len() != mesh.vertices.len() || mesh.tangents.iter().any(|t| t.x == 0.0 && t.y == 0.0 && t.z == 0.0)) {
        mesh.compute_tangents();
    }
    if !mesh.skin.is_empty() {
        mesh.skin.resize(mesh.vertices.len(), SkinWeights::default());
    }
    let clips = match &skeleton {
        Some((sk, node_bone)) => read_clips(&doc, sk, node_bone)?,
        None => Vec::new(),
    };
    let materials = read_materials(&doc);
    Ok(Model { mesh: mesh.finish(), skeleton: skeleton.map(|s| s.0), clips, parts, materials })
}

/// glTF texture index → its image index.
fn texture_image(doc: &Doc, info: Option<&Value>) -> Option<usize> {
    let t = info?.get("index")?.as_usize()?;
    doc.json.get("textures")?.items().get(t)?.get("source")?.as_usize()
}

fn read_materials(doc: &Doc) -> Vec<ModelMaterial> {
    let images = doc.json.get("images").map(|v| v.items().len()).unwrap_or(0);
    let valid = |i: Option<usize>| i.filter(|&i| i < images);
    doc.json
        .get("materials")
        .map(|m| m.items())
        .unwrap_or(&[])
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let pbr = m.get("pbrMetallicRoughness");
            let num = |v: Option<&Value>, d: f32| v.and_then(|v| v.as_f64()).map_or(d, |x| x as f32);
            let alpha = match m.get("alphaMode").and_then(|v| v.as_str()) {
                Some("MASK") => AlphaMode::Mask(num(m.get("alphaCutoff"), 0.5)),
                Some("BLEND") => AlphaMode::Blend,
                _ => AlphaMode::Opaque,
            };
            ModelMaterial {
                name: m.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("material_{i}")),
                base_color: pbr.and_then(|p| p.get("baseColorFactor")).and_then(|v| v.floats::<4>()).unwrap_or([1.0; 4]),
                base_texture: valid(texture_image(doc, pbr.and_then(|p| p.get("baseColorTexture")))),
                normal_texture: valid(texture_image(doc, m.get("normalTexture"))),
                normal_scale: num(m.get("normalTexture").and_then(|t| t.get("scale")), 1.0),
                metal_rough_texture: valid(texture_image(doc, pbr.and_then(|p| p.get("metallicRoughnessTexture")))),
                occlusion_texture: valid(texture_image(doc, m.get("occlusionTexture"))),
                occlusion_strength: num(m.get("occlusionTexture").and_then(|t| t.get("strength")), 1.0),
                emissive: m.get("emissiveFactor").and_then(|v| v.floats::<3>()).map_or(Vec3::ZERO, |e| Vec3::new(e[0], e[1], e[2])),
                emissive_texture: valid(texture_image(doc, m.get("emissiveTexture"))),
                metallic: num(pbr.and_then(|p| p.get("metallicFactor")), 1.0),
                roughness: num(pbr.and_then(|p| p.get("roughnessFactor")), 1.0),
                alpha,
                double_sided: m.get("doubleSided").and_then(|v| v.as_bool()).unwrap_or(false),
            }
        })
        .collect()
}

/// The images of a glTF file (embedded in a buffer, a `data:` URI, or a
/// file next to it through `external`), in file order. An image that
/// can't be read is an error.
pub fn read_images(data: &[u8], external: &mut dyn FnMut(&str) -> Option<Vec<u8>>) -> Result<Vec<ModelImage>, String> {
    let doc = read_doc(data, external)?;
    let mut out = Vec::new();
    for (i, im) in doc.json.get("images").map(|v| v.items()).unwrap_or(&[]).iter().enumerate() {
        let bytes: Vec<u8> = if let Some(bv_i) = im.get("bufferView").and_then(|v| v.as_usize()) {
            let bv = doc.json.get("bufferViews").and_then(|v| v.items().get(bv_i)).ok_or("gltf: bad image bufferView")?;
            let buf = doc.buffers.get(bv.get("buffer").and_then(|v| v.as_usize()).unwrap_or(0)).ok_or("gltf: bad buffer")?;
            let off = bv.get("byteOffset").and_then(|v| v.as_usize()).unwrap_or(0);
            let len = bv.get("byteLength").and_then(|v| v.as_usize()).ok_or("gltf: bufferView without byteLength")?;
            buf.get(off..off + len).ok_or("gltf: image reads past buffer end")?.to_vec()
        } else {
            match im.get("uri").and_then(|v| v.as_str()) {
                Some(uri) if uri.starts_with("data:") => base64(uri.split_once(";base64,").ok_or("gltf: unsupported image data URI")?.1)?,
                Some(uri) => {
                    let decoded = percent_decode(uri);
                    external(&decoded).or_else(|| external(uri)).ok_or_else(|| format!("gltf: cannot read image '{uri}'"))?
                }
                None => return Err(format!("gltf: image {i} has neither uri nor bufferView")),
            }
        };
        let mime = im.get("mimeType").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| {
            if bytes.starts_with(b"\x89PNG") {
                "image/png".into()
            } else if bytes.starts_with(&[0xFF, 0xD8]) {
                "image/jpeg".into()
            } else {
                "application/octet-stream".into()
            }
        });
        let name = im.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        out.push(ModelImage { name, mime, bytes });
    }
    Ok(out)
}

/// `%20` and friends in image file names.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parent and rest (world) transform of every node in the scene.
struct NodeTree {
    parent: Vec<Option<usize>>,
    world: Vec<Mat4>,
    depth: Vec<usize>,
}

impl NodeTree {
    fn build(doc: &Doc, roots: &[usize]) -> Result<NodeTree, String> {
        let n = doc.json.get("nodes").map(|n| n.items().len()).unwrap_or(0);
        let mut t = NodeTree { parent: vec![None; n], world: vec![Mat4::IDENTITY; n], depth: vec![0; n] };
        let mut stack: Vec<(usize, Mat4, usize)> = roots.iter().map(|&r| (r, Mat4::IDENTITY, 0)).collect();
        let mut seen = vec![false; n];
        while let Some((i, parent, d)) = stack.pop() {
            let node = doc.json.get("nodes").and_then(|v| v.items().get(i)).ok_or("gltf: bad node index")?;
            if std::mem::replace(&mut seen[i], true) || d > 64 {
                return Err("gltf: node hierarchy has a cycle".into());
            }
            t.world[i] = parent * node_matrix(node);
            t.depth[i] = d;
            for c in node.get("children").map(|c| c.items()).unwrap_or(&[]) {
                let c = c.as_usize().filter(|&c| c < n).ok_or("gltf: bad child index")?;
                t.parent[c] = Some(i);
                stack.push((c, t.world[i], d + 1));
            }
        }
        Ok(t)
    }
}

/// Rotation of a (scale-free) 3×3 matrix.
fn quat_from_cols(x: Vec3, y: Vec3, z: Vec3) -> Quat {
    let tr = x.x + y.y + z.z;
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        Quat::new((y.z - z.y) / s, (z.x - x.z) / s, (x.y - y.x) / s, 0.25 * s)
    } else if x.x > y.y && x.x > z.z {
        let s = (1.0 + x.x - y.y - z.z).sqrt() * 2.0;
        Quat::new(0.25 * s, (y.x + x.y) / s, (z.x + x.z) / s, (y.z - z.y) / s)
    } else if y.y > z.z {
        let s = (1.0 + y.y - x.x - z.z).sqrt() * 2.0;
        Quat::new((y.x + x.y) / s, 0.25 * s, (z.y + y.z) / s, (z.x - x.z) / s)
    } else {
        let s = (1.0 + z.z - x.x - y.y).sqrt() * 2.0;
        Quat::new((z.x + x.z) / s, (z.y + y.z) / s, 0.25 * s, (x.y - y.x) / s)
    };
    q.normalize()
}

/// A node's local transform as translation/rotation/scale.
fn node_trs(n: &Value) -> Trs {
    if n.get("matrix").is_some() {
        let m = node_matrix(n);
        let c = |i: usize| Vec3::new(m.cols[i].x, m.cols[i].y, m.cols[i].z);
        let s = Vec3::new(c(0).length(), c(1).length(), c(2).length());
        let safe = |v: f32| if v.abs() < 1e-8 { 1.0 } else { v };
        let r = quat_from_cols(c(0) * (1.0 / safe(s.x)), c(1) * (1.0 / safe(s.y)), c(2) * (1.0 / safe(s.z)));
        return Trs { t: c(3), r, s };
    }
    let t = n.get("translation").and_then(|v| v.floats::<3>()).map(|v| Vec3::new(v[0], v[1], v[2])).unwrap_or(Vec3::ZERO);
    let r = n.get("rotation").and_then(|v| v.floats::<4>()).map(|q| Quat::new(q[0], q[1], q[2], q[3]).normalize()).unwrap_or(Quat::IDENTITY);
    let s = n.get("scale").and_then(|v| v.floats::<3>()).map(|v| Vec3::new(v[0], v[1], v[2])).unwrap_or(Vec3::ONE);
    Trs { t, r, s }
}

/// One skeleton made of the joints of every skin (parents first). Also
/// fills `doc.skins`: per skin, its joint index → bone index. Returns the
/// skeleton and node → bone.
/// A skeleton and, per glTF node, the bone it became.
type SkeletonAndMap = (Skeleton, Vec<Option<usize>>);

fn read_skeleton(doc: &mut Doc, tree: &NodeTree) -> Result<Option<SkeletonAndMap>, String> {
    let skins: Vec<Value> = doc.json.get("skins").map(|s| s.items().to_vec()).unwrap_or_default();
    if skins.is_empty() {
        return Ok(None);
    }
    let n = tree.parent.len();
    // Joint nodes with their inverse bind matrix (first skin that has them).
    let mut joints: Vec<(usize, Mat4)> = Vec::new();
    for sk in &skins {
        let list: Vec<usize> = sk.get("joints").map(|j| j.items().iter().filter_map(|v| v.as_usize()).collect()).unwrap_or_default();
        if list.iter().any(|&j| j >= n) {
            return Err("gltf: skin joint is not a node".into());
        }
        let ibm = match sk.get("inverseBindMatrices").and_then(|v| v.as_usize()) {
            Some(a) => {
                let (m, c) = accessor(doc, a)?;
                if c != 16 || m.len() < list.len() * 16 {
                    return Err("gltf: inverseBindMatrices must be MAT4, one per joint".into());
                }
                m
            }
            None => Vec::new(),
        };
        for (k, &j) in list.iter().enumerate() {
            if joints.iter().any(|x| x.0 == j) {
                continue;
            }
            let m = if ibm.is_empty() {
                Mat4::IDENTITY
            } else {
                let f = &ibm[k * 16..k * 16 + 16];
                let c = |i: usize| Vec4::new(f[i * 4], f[i * 4 + 1], f[i * 4 + 2], f[i * 4 + 3]);
                Mat4::from_cols(c(0), c(1), c(2), c(3))
            };
            joints.push((j, m));
        }
        if joints.len() > u16::MAX as usize {
            return Err("gltf: too many joints".into());
        }
    }
    // Parents before children.
    joints.sort_by_key(|(j, _)| tree.depth[*j]);
    let mut node_bone = vec![None; n];
    for (b, (j, _)) in joints.iter().enumerate() {
        node_bone[*j] = Some(b);
    }
    let mut names: Vec<String> = Vec::new();
    let mut bones = Vec::new();
    for (j, ibm) in &joints {
        let node = doc.json.get("nodes").and_then(|v| v.items().get(*j)).ok_or("gltf: bad node index")?;
        let mut name = node.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("bone_{j}"));
        if names.contains(&name) {
            name = format!("{name}_{j}");
        }
        names.push(name.clone());
        let parent_node = tree.parent[*j];
        let parent = parent_node.and_then(|p| node_bone[p]);
        let pre = match (parent, parent_node) {
            (None, Some(p)) => tree.world[p],
            _ => Mat4::IDENTITY,
        };
        bones.push(Bone { name, parent, rest: node_trs(node), inverse_bind: *ibm, pre });
    }
    doc.skins = skins
        .iter()
        .map(|sk| sk.get("joints").map(|j| j.items().iter().map(|v| v.as_usize().and_then(|j| node_bone.get(j).copied().flatten()).unwrap_or(0)).collect()).unwrap_or_default())
        .collect();
    let skel = Skeleton { bones, map: Vec::new() };
    skel.validate().map_err(|e| format!("gltf: {e}"))?;
    Ok(Some((skel, node_bone)))
}

/// Animations of joints as clips (other targets are skipped).
fn read_clips(doc: &Doc, skel: &Skeleton, node_bone: &[Option<usize>]) -> Result<Vec<Clip>, String> {
    let mut clips = Vec::new();
    for (ai, a) in doc.json.get("animations").map(|a| a.items()).unwrap_or(&[]).iter().enumerate() {
        let samplers = a.get("samplers").map(|s| s.items()).unwrap_or(&[]);
        let mut clip = Clip { name: a.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("anim_{ai}")), looping: true, ..Default::default() };
        for ch in a.get("channels").map(|c| c.items()).unwrap_or(&[]) {
            let Some(target) = ch.get("target") else { continue };
            let Some(bone) = target.get("node").and_then(|v| v.as_usize()).and_then(|n| node_bone.get(n).copied().flatten()) else { continue };
            let prop = match target.get("path").and_then(|v| v.as_str()) {
                Some("translation") => TrackProp::Position,
                Some("rotation") => TrackProp::Rotation,
                Some("scale") => TrackProp::Scale,
                _ => continue,
            };
            let smp = ch.get("sampler").and_then(|v| v.as_usize()).and_then(|i| samplers.get(i)).ok_or("gltf: bad animation sampler")?;
            let (times, _) = accessor(doc, smp.get("input").and_then(|v| v.as_usize()).ok_or("gltf: sampler without input")?)?;
            let (vals, comps) = accessor(doc, smp.get("output").and_then(|v| v.as_usize()).ok_or("gltf: sampler without output")?)?;
            let kind = smp.get("interpolation").and_then(|v| v.as_str()).unwrap_or("LINEAR");
            // CUBICSPLINE stores (in-tangent, value, out-tangent) per key: keep the value.
            let (per_key, offset) = if kind == "CUBICSPLINE" { (3, 1) } else { (1, 0) };
            let want = if prop == TrackProp::Rotation { 4 } else { 3 };
            if comps != want || vals.len() < times.len() * per_key * comps {
                return Err(format!("gltf: animation '{}' has bad output data", clip.name));
            }
            let values = (0..times.len())
                .map(|k| {
                    let v = &vals[(k * per_key + offset) * comps..][..comps];
                    Vec4::new(v[0], v[1], v[2], if comps == 4 { v[3] } else { 0.0 })
                })
                .collect();
            if times.windows(2).any(|w| w[1] < w[0]) {
                return Err(format!("gltf: animation '{}' key times go backwards", clip.name));
            }
            clip.length = clip.length.max(times.last().copied().unwrap_or(0.0));
            let interp = if kind == "STEP" { Interp::Step } else { Interp::Linear };
            clip.tracks.push(Track { target: skel.bones[bone].name.clone(), prop, interp, times, values });
        }
        if !clip.tracks.is_empty() {
            clips.push(clip);
        }
    }
    Ok(clips)
}

fn node_matrix(n: &Value) -> Mat4 {
    if let Some(m) = n.get("matrix").and_then(|m| m.floats::<16>()) {
        let c = |i: usize| Vec4::new(m[i * 4], m[i * 4 + 1], m[i * 4 + 2], m[i * 4 + 3]);
        return Mat4::from_cols(c(0), c(1), c(2), c(3));
    }
    let t = n.get("translation").and_then(|v| v.floats::<3>()).map(|v| Vec3::new(v[0], v[1], v[2])).unwrap_or(Vec3::ZERO);
    let r = n.get("rotation").and_then(|v| v.floats::<4>()).map(|q| Quat::new(q[0], q[1], q[2], q[3])).unwrap_or(Quat::IDENTITY);
    let s = n.get("scale").and_then(|v| v.floats::<3>()).map(|v| Vec3::new(v[0], v[1], v[2])).unwrap_or(Vec3::ONE);
    Mat4::from_trs(t, r, s)
}

fn walk(doc: &Doc, idx: usize, parent: Mat4, out: &mut Mesh, parts: &mut Vec<ModelPart>, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err("gltf: node hierarchy too deep (cycle?)".into());
    }
    let node = doc.json.get("nodes").and_then(|n| n.items().get(idx)).ok_or("gltf: bad node index")?;
    let m = parent * node_matrix(node);
    if let Some(mi) = node.get("mesh").and_then(|v| v.as_usize()) {
        let me = doc.json.get("meshes").and_then(|v| v.items().get(mi)).ok_or("gltf: bad mesh index")?;
        // A skinned mesh ignores its node's transform: the joints place it.
        let skin = node.get("skin").and_then(|v| v.as_usize()).map(|s| doc.skins.get(s).ok_or("gltf: bad skin index")).transpose()?;
        let mm = if skin.is_some() { Mat4::IDENTITY } else { m };
        for prim in me.get("primitives").map(|p| p.items()).unwrap_or(&[]) {
            let first = out.indices.len() as u32;
            primitive(doc, prim, &mm, skin.map(|v| v.as_slice()), out)?;
            let count = out.indices.len() as u32 - first;
            let material = prim.get("material").and_then(|v| v.as_usize());
            match parts.last_mut() {
                _ if count == 0 => {}
                Some(last) if last.material == material && last.first + last.count == first => last.count += count,
                _ => parts.push(ModelPart { first, count, material }),
            }
        }
    }
    for c in node.get("children").map(|c| c.items()).unwrap_or(&[]) {
        walk(doc, c.as_usize().ok_or("gltf: bad child index")?, m, out, parts, depth + 1)?;
    }
    Ok(())
}

/// Read accessor `i` as `comps`-wide float rows (normalized ints → 0..1 / -1..1).
fn accessor(doc: &Doc, i: usize) -> Result<(Vec<f32>, usize), String> {
    let a = doc.json.get("accessors").and_then(|v| v.items().get(i)).ok_or("gltf: bad accessor index")?;
    let count = a.get("count").and_then(|v| v.as_usize()).ok_or("gltf: accessor without count")?;
    let comps = match a.get("type").and_then(|v| v.as_str()) {
        Some("SCALAR") => 1,
        Some("VEC2") => 2,
        Some("VEC3") => 3,
        Some("VEC4") => 4,
        Some("MAT4") => 16,
        t => return Err(format!("gltf: unsupported accessor type {t:?}")),
    };
    let ct = a.get("componentType").and_then(|v| v.as_u32()).ok_or("gltf: accessor without componentType")?;
    let norm = a.get("normalized").and_then(|v| v.as_bool()).unwrap_or(false);
    let csize = match ct {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => return Err(format!("gltf: bad componentType {ct}")),
    };
    let mut out = vec![0.0f32; count * comps];
    let Some(bv_i) = a.get("bufferView").and_then(|v| v.as_usize()) else {
        return Ok((out, comps)); // all zeros per spec (sparse not supported)
    };
    let bv = doc.json.get("bufferViews").and_then(|v| v.items().get(bv_i)).ok_or("gltf: bad bufferView")?;
    let buf = doc.buffers.get(bv.get("buffer").and_then(|v| v.as_usize()).unwrap_or(0)).ok_or("gltf: bad buffer")?;
    let off = bv.get("byteOffset").and_then(|v| v.as_usize()).unwrap_or(0) + a.get("byteOffset").and_then(|v| v.as_usize()).unwrap_or(0);
    let stride = bv.get("byteStride").and_then(|v| v.as_usize()).unwrap_or(comps * csize);
    for e in 0..count {
        for c in 0..comps {
            let p = off + e * stride + c * csize;
            let b = buf.get(p..p + csize).ok_or("gltf: accessor reads past buffer end")?;
            out[e * comps + c] = match ct {
                5126 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                5121 if norm => b[0] as f32 / 255.0,
                5121 => b[0] as f32,
                5120 if norm => (b[0] as i8 as f32 / 127.0).max(-1.0),
                5120 => b[0] as i8 as f32,
                5123 if norm => u16::from_le_bytes([b[0], b[1]]) as f32 / 65535.0,
                5123 => u16::from_le_bytes([b[0], b[1]]) as f32,
                5122 if norm => (i16::from_le_bytes([b[0], b[1]]) as f32 / 32767.0).max(-1.0),
                5122 => i16::from_le_bytes([b[0], b[1]]) as f32,
                _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
            };
        }
    }
    Ok((out, comps))
}

fn primitive(doc: &Doc, prim: &Value, m: &Mat4, skin: Option<&[usize]>, out: &mut Mesh) -> Result<(), String> {
    if prim.get("mode").and_then(|v| v.as_u32()).unwrap_or(4) != 4 {
        return Ok(()); // points/lines/strips skipped
    }
    let attrs = prim.get("attributes").ok_or("gltf: primitive without attributes")?;
    let (pos, pc) = accessor(doc, attrs.get("POSITION").and_then(|v| v.as_usize()).ok_or("gltf: primitive without POSITION")?)?;
    if pc != 3 {
        return Err("gltf: POSITION must be VEC3".into());
    }
    let n = pos.len() / 3;
    let normals = match attrs.get("NORMAL").and_then(|v| v.as_usize()) {
        Some(i) => Some(accessor(doc, i)?.0),
        None => None,
    };
    let uvs = match attrs.get("TEXCOORD_0").and_then(|v| v.as_usize()) {
        Some(i) => Some(accessor(doc, i)?).filter(|(_, c)| *c == 2).map(|(v, _)| v),
        None => None,
    };
    let colors = match attrs.get("COLOR_0").and_then(|v| v.as_usize()) {
        Some(i) => Some(accessor(doc, i)?),
        None => None,
    };
    let tangents = match attrs.get("TANGENT").and_then(|v| v.as_usize()) {
        Some(i) => Some(accessor(doc, i)?).filter(|(v, c)| *c == 4 && v.len() >= n * 4).map(|(v, _)| v),
        None => None,
    };
    if tangents.is_some() {
        // Parts before this had none: zeros (made later, `import_model`).
        out.tangents.resize(out.vertices.len(), rail_math::Vec4::ZERO);
    }
    let mut base = Vec3::ONE;
    if let Some(mat) = prim.get("material").and_then(|v| v.as_usize()).and_then(|i| doc.json.get("materials").and_then(|v| v.items().get(i).cloned())) {
        if let Some(f) = mat.get("pbrMetallicRoughness").and_then(|p| p.get("baseColorFactor")).and_then(|v| v.floats::<4>()) {
            base = Vec3::new(f[0], f[1], f[2]);
        }
    }
    // Bone weights (only for skinned nodes).
    let weights = match skin {
        Some(map) => {
            let j = attrs.get("JOINTS_0").and_then(|v| v.as_usize()).ok_or("gltf: skinned primitive without JOINTS_0")?;
            let w = attrs.get("WEIGHTS_0").and_then(|v| v.as_usize()).ok_or("gltf: skinned primitive without WEIGHTS_0")?;
            let ((jv, jc), (wv, wc)) = (accessor(doc, j)?, accessor(doc, w)?);
            if jc != 4 || wc != 4 || jv.len() < n * 4 || wv.len() < n * 4 {
                return Err("gltf: JOINTS_0/WEIGHTS_0 must be VEC4, one per vertex".into());
            }
            let sw: Result<Vec<SkinWeights>, String> = (0..n)
                .map(|i| {
                    let mut s = SkinWeights::default();
                    for k in 0..4 {
                        let w = wv[i * 4 + k].max(0.0);
                        s.weights[k] = w;
                        let joint = jv[i * 4 + k] as usize;
                        s.joints[k] = match map.get(joint) {
                            Some(&b) => b as u16,
                            None if w == 0.0 => 0,
                            None => return Err("gltf: vertex uses a joint the skin does not have".to_string()),
                        };
                    }
                    Ok(s)
                })
                .collect();
            Some(sw?)
        }
        None => None,
    };
    if weights.is_some() {
        // Static parts before this keep zero weights (they don't move).
        out.skin.resize(out.vertices.len(), SkinWeights::default());
    }
    let indices: Vec<u32> = match prim.get("indices").and_then(|v| v.as_usize()) {
        Some(i) => accessor(doc, i)?.0.iter().map(|&v| v as u32).collect(),
        None => (0..n as u32).collect(),
    };
    // Normal matrix: inverse-transpose is approximated by the upper 3x3 then
    // renormalized (exact for rotation + uniform scale).
    let vtx = |i: usize| Vec3::new(pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]);
    for tri in indices.chunks_exact(3) {
        let ids = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        if ids.iter().any(|&i| i >= n) {
            return Err("gltf: index out of range".into());
        }
        let p = ids.map(|i| m.transform_point(vtx(i)));
        let flat = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
        let b = out.vertices.len() as u32;
        for (k, &i) in ids.iter().enumerate() {
            let normal = match &normals {
                Some(nv) => m.transform_vector(Vec3::new(nv[i * 3], nv[i * 3 + 1], nv[i * 3 + 2])).normalize_or_zero(),
                None => flat,
            };
            let color = match &colors {
                Some((c, cc)) if *cc >= 3 => Vec3::new(c[i * cc], c[i * cc + 1], c[i * cc + 2]).mul_elem(base),
                _ => base,
            };
            let uv = uvs.as_ref().and_then(|t| Some(rail_math::Vec2::new(*t.get(i * 2)?, *t.get(i * 2 + 1)?))).unwrap_or_default();
            out.vertices.push(Vertex { pos: p[k], normal, color, uv });
            match &tangents {
                Some(tv) => {
                    let d = m.transform_vector(Vec3::new(tv[i * 4], tv[i * 4 + 1], tv[i * 4 + 2])).normalize_or_zero();
                    out.tangents.push(rail_math::Vec4::new(d.x, d.y, d.z, if tv[i * 4 + 3] < 0.0 { -1.0 } else { 1.0 }));
                }
                None if !out.tangents.is_empty() => out.tangents.push(rail_math::Vec4::ZERO),
                None => {}
            }
            if let Some(w) = &weights {
                out.skin.push(w[i]);
            } else if !out.skin.is_empty() {
                out.skin.push(SkinWeights::default());
            }
        }
        out.indices.extend_from_slice(&[b, b + 1, b + 2]);
    }
    Ok(())
}

/// Load `.gltf` / `.glb` from disk (external buffers relative to the file),
/// in its rest pose.
pub fn load(path: &str) -> Result<Mesh, String> {
    Ok(load_model(path)?.rest_mesh())
}

/// Load mesh, skeleton and animations from a `.gltf` / `.glb` file.
pub fn load_model(path: &str) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let dir = std::path::Path::new(path).parent().unwrap_or(std::path::Path::new(".")).to_path_buf();
    let mut model = import_model(&data, &mut |uri| {
        if uri.contains("..") || uri.contains(':') {
            return None; // stay inside the asset folder
        }
        std::fs::read(dir.join(uri)).ok()
    })
    .map_err(|e| format!("{path}: {e}"))?;
    // Size and up axis from `<model>.import`, if there is one.
    crate::model_import::ModelImport::read(path)?.apply_model(&mut model);
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(d: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in d.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for k in 0..4 {
                if k <= c.len() {
                    s.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    /// One triangle, u16 indices, translated node under a scaled parent.
    fn tri_buffer() -> Vec<u8> {
        let mut b = Vec::new();
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for i in [0u16, 1, 2, 0] {
            b.extend_from_slice(&i.to_le_bytes());
        }
        b
    }

    fn json(uri: Option<&str>) -> String {
        let uri = uri.map(|u| format!(r#""uri":"{u}","#)).unwrap_or_default();
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"scale":[2,2,2],"children":[1]}},{{"mesh":0,"translation":[1,0,0]}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"indices":1,"material":0}}]}}],
            "materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1,0.5,0.25,1]}}}}],
            "buffers":[{{{uri}"byteLength":44}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":6}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},
                         {{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}}]}}"#
        )
    }

    fn check(m: &Mesh) {
        assert_eq!(m.tri_count(), 1);
        assert_eq!(m.vertices[0].pos, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(m.vertices[1].pos, Vec3::new(4.0, 0.0, 0.0));
        assert_eq!(m.vertices[2].pos, Vec3::new(2.0, 2.0, 0.0));
        assert_eq!(m.vertices[0].color, Vec3::new(1.0, 0.5, 0.25));
        assert!((m.vertices[0].normal.z - 1.0).abs() < 1e-6);
    }

    #[test]
    fn embedded_base64_gltf() {
        let uri = format!("data:application/octet-stream;base64,{}", b64(&tri_buffer()));
        let m = import(json(Some(&uri)).as_bytes(), &mut |_| None).unwrap();
        check(&m);
    }

    #[test]
    fn external_buffer_gltf() {
        let m = import(json(Some("tri.bin")).as_bytes(), &mut |u| (u == "tri.bin").then(tri_buffer)).unwrap();
        check(&m);
        assert!(import(json(Some("missing.bin")).as_bytes(), &mut |_| None).is_err());
    }

    #[test]
    fn binary_glb() {
        let mut j = json(None).into_bytes();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let mut bin = tri_buffer();
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let mut g = Vec::new();
        g.extend_from_slice(b"glTF");
        g.extend_from_slice(&2u32.to_le_bytes());
        g.extend_from_slice(&((12 + 8 + j.len() + 8 + bin.len()) as u32).to_le_bytes());
        g.extend_from_slice(&(j.len() as u32).to_le_bytes());
        g.extend_from_slice(b"JSON");
        g.extend_from_slice(&j);
        g.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        g.extend_from_slice(b"BIN\0");
        g.extend_from_slice(&bin);
        check(&import(&g, &mut |_| None).unwrap());
    }

    /// Packs float/u8 arrays into one buffer; returns (bytes, views json, accessors json).
    struct Packer {
        bytes: Vec<u8>,
        views: Vec<String>,
        accs: Vec<String>,
    }

    impl Packer {
        fn add(&mut self, data: &[u8], count: usize, ty: &str, ct: u32) -> usize {
            while self.bytes.len() % 4 != 0 {
                self.bytes.push(0);
            }
            let off = self.bytes.len();
            self.bytes.extend_from_slice(data);
            self.views.push(format!(r#"{{"buffer":0,"byteOffset":{off},"byteLength":{}}}"#, data.len()));
            self.accs.push(format!(r#"{{"bufferView":{},"componentType":{ct},"count":{count},"type":"{ty}"}}"#, self.views.len() - 1));
            self.accs.len() - 1
        }
        fn floats(&mut self, v: &[f32], count: usize, ty: &str) -> usize {
            let b: Vec<u8> = v.iter().flat_map(|f| f.to_le_bytes()).collect();
            self.add(&b, count, ty, 5126)
        }
    }

    fn skinned_gltf() -> String {
        let mut p = Packer { bytes: Vec::new(), views: Vec::new(), accs: Vec::new() };
        let pos = p.floats(&[1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 2.0, 0.0], 3, "VEC3");
        let joints = p.add(&[0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], 3, "VEC4", 5121);
        let weights = p.floats(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], 3, "VEC4");
        let mut ibm = Vec::new();
        for m in [Mat4::translation(Vec3::new(0.0, 0.0, -5.0)), Mat4::translation(Vec3::new(0.0, -1.0, -5.0))] {
            for c in m.cols {
                ibm.extend_from_slice(&[c.x, c.y, c.z, c.w]);
            }
        }
        let ibm = p.floats(&ibm, 2, "MAT4");
        let times = p.floats(&[0.0, 1.0], 2, "SCALAR");
        let q = Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_2);
        let rots = p.floats(&[0.0, 0.0, 0.0, 1.0, q.x, q.y, q.z, q.w], 2, "VEC4");
        let uri = format!("data:application/octet-stream;base64,{}", b64(&p.bytes));
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"name":"Armature","translation":[0,0,5],"children":[1,3]}},
                     {{"name":"root","children":[2]}},
                     {{"name":"tip","translation":[0,1,0]}},
                     {{"name":"body","mesh":0,"skin":0,"translation":[100,0,0]}}],
            "skins":[{{"joints":[1,2],"inverseBindMatrices":{ibm}}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{pos},"JOINTS_0":{joints},"WEIGHTS_0":{weights}}}}}]}}],
            "animations":[{{"name":"Wave","channels":[{{"sampler":0,"target":{{"node":2,"path":"rotation"}}}},{{"sampler":0,"target":{{"node":0,"path":"rotation"}}}}],
                            "samplers":[{{"input":{times},"output":{rots},"interpolation":"LINEAR"}}]}}],
            "buffers":[{{"uri":"{uri}","byteLength":{}}}],
            "bufferViews":[{}],
            "accessors":[{}]}}"#,
            p.bytes.len(),
            p.views.join(","),
            p.accs.join(",")
        )
    }

    #[test]
    fn skins_and_animations() {
        let src = skinned_gltf();
        let model = import_model(src.as_bytes(), &mut |_| None).unwrap();
        let sk = model.skeleton.as_ref().unwrap();
        let names: Vec<&str> = sk.bones.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["root", "tip"]);
        assert_eq!(sk.bones[1].parent, Some(0));
        assert_eq!(model.mesh.skin.len(), model.mesh.vertices.len());
        // Bind space = world here; the mesh node's own transform is ignored.
        assert_eq!(model.mesh.vertices[1].pos, Vec3::new(1.0, 2.0, 0.0));
        let rest = model.rest_mesh();
        assert!(rest.skin.is_empty());
        assert!((rest.vertices[1].pos - Vec3::new(1.0, 2.0, 0.0)).length() < 1e-5, "rest pose = bind pose");
        // One clip; the armature's channel is not a joint and is skipped.
        assert_eq!(model.clips.len(), 1);
        let clip = &model.clips[0];
        assert_eq!((clip.name.as_str(), clip.length, clip.tracks.len()), ("Wave", 1.0, 1));
        let mut pose = sk.rest_pose();
        clip.apply(&clip.bind(sk), 1.0, &mut pose);
        let mut pal = Vec::new();
        sk.palette(&pose, &mut pal);
        let mut out = Mesh::new();
        skin_mesh(&model.mesh, &pal, &mut out);
        // The tip turned 90° about its own Y axis, at (0, 1, 5).
        let q = Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_2);
        let want = Vec3::new(0.0, 1.0, 5.0) + q.rotate(Vec3::new(1.0, 2.0, 0.0) - Vec3::new(0.0, 1.0, 5.0));
        assert!((out.vertices[1].pos - want).length() < 1e-4, "{:?} vs {want:?}", out.vertices[1].pos);
        assert!((out.vertices[0].pos - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-5, "root vertex stays");
        // Plain import shows the rest pose.
        let m = import(src.as_bytes(), &mut |_| None).unwrap();
        assert_eq!(m.tri_count(), 1);
        // A vertex pointing at a joint the skin lacks is an error.
        let bad = src.replace(r#""joints":[1,2]"#, r#""joints":[1]"#);
        assert!(import_model(bad.as_bytes(), &mut |_| None).is_err());
    }

    #[test]
    fn tangents_are_read_or_made() {
        let mut p = Packer { bytes: Vec::new(), views: Vec::new(), accs: Vec::new() };
        let pos = p.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], 3, "VEC3");
        let uv = p.floats(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0], 3, "VEC2");
        let tan = p.floats(&[0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 0.0, -1.0], 3, "VEC4");
        let uri = format!("data:application/octet-stream;base64,{}", b64(&p.bytes));
        let doc = |with: bool| {
            let t = if with { format!(r#","TANGENT":{tan}"#) } else { String::new() };
            format!(
                r#"{{"asset":{{"version":"2.0"}},"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0}}],
                "meshes":[{{"primitives":[{{"attributes":{{"POSITION":{pos},"TEXCOORD_0":{uv}{t}}}}},{{"attributes":{{"POSITION":{pos},"TEXCOORD_0":{uv}}}}}]}}],
                "buffers":[{{"uri":"{uri}","byteLength":{}}}],"bufferViews":[{}],"accessors":[{}]}}"#,
                p.bytes.len(),
                p.views.join(","),
                p.accs.join(",")
            )
        };
        // The file's tangents for the first part; the second part had none,
        // so all are made from the texture coordinates (+u = +x here).
        let m = import_model(doc(true).as_bytes(), &mut |_| None).unwrap();
        assert_eq!(m.mesh.tangents.len(), m.mesh.vertices.len());
        assert!(m.mesh.tangents.iter().all(|t| (t.x - 1.0).abs() < 1e-4), "{:?}", m.mesh.tangents);
        // Without any: none (made when needed).
        let m = import_model(doc(false).as_bytes(), &mut |_| None).unwrap();
        assert!(m.mesh.tangents.is_empty());
        let mut mesh = m.mesh.clone();
        mesh.ensure_tangents();
        assert!(mesh.tangents.iter().all(|t| (t.x - 1.0).abs() < 1e-4 && t.w.abs() == 1.0));
    }

    /// Two triangles with different materials (one textured, one see-through),
    /// a third with the first material again, and three images: in the
    /// buffer, as a data URI, and in a file next to the model.
    fn materials_gltf() -> String {
        let mut p = Packer { bytes: Vec::new(), views: Vec::new(), accs: Vec::new() };
        let pos = p.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0], 3, "VEC3");
        let uv = p.floats(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0], 3, "VEC2");
        let png = b"\x89PNG\r\n\x1a\nfake";
        while p.bytes.len() % 4 != 0 {
            p.bytes.push(0);
        }
        let off = p.bytes.len();
        p.bytes.extend_from_slice(png);
        p.views.push(format!(r#"{{"buffer":0,"byteOffset":{off},"byteLength":{}}}"#, png.len()));
        let png_view = p.views.len() - 1;
        let jpeg = b64(&[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]);
        let uri = format!("data:application/octet-stream;base64,{}", b64(&p.bytes));
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"mesh":0}}],
            "meshes":[{{"primitives":[
                {{"attributes":{{"POSITION":{pos},"TEXCOORD_0":{uv}}},"material":0}},
                {{"attributes":{{"POSITION":{pos}}},"material":1}},
                {{"attributes":{{"POSITION":{pos}}},"material":1}},
                {{"attributes":{{"POSITION":{pos}}},"material":0}}]}}],
            "materials":[
                {{"name":"Skin","pbrMetallicRoughness":{{"baseColorFactor":[1,0.5,0.25,1],"baseColorTexture":{{"index":0}},"metallicFactor":0,"roughnessFactor":0.75,"metallicRoughnessTexture":{{"index":2}}}},
                  "normalTexture":{{"index":1,"scale":0.5}},"occlusionTexture":{{"index":0,"strength":0.25}},"emissiveFactor":[0.5,0,0],"emissiveTexture":{{"index":2}},"doubleSided":true}},
                {{"pbrMetallicRoughness":{{"baseColorFactor":[0,0,1,0.5]}},"alphaMode":"BLEND"}}],
            "textures":[{{"source":0}},{{"source":1}},{{"source":2}}],
            "images":[{{"bufferView":{png_view},"mimeType":"image/png","name":"skin"}},
                      {{"uri":"data:image/jpeg;base64,{jpeg}"}},
                      {{"uri":"glow%20map.png"}}],
            "buffers":[{{"uri":"{uri}","byteLength":{}}}],
            "bufferViews":[{}],
            "accessors":[{}]}}"#,
            p.bytes.len(),
            p.views.join(","),
            p.accs.join(",")
        )
    }

    #[test]
    fn materials_parts_and_images() {
        let src = materials_gltf();
        let model = import_model(src.as_bytes(), &mut |_| None).unwrap();
        // Adjacent primitives with the same material share a part.
        let parts: Vec<(u32, u32, Option<usize>)> = model.parts.iter().map(|p| (p.first, p.count, p.material)).collect();
        assert_eq!(parts, [(0, 3, Some(0)), (3, 6, Some(1)), (9, 3, Some(0))]);
        assert_eq!(model.parts.iter().map(|p| p.count as usize).sum::<usize>(), model.mesh.indices.len());
        let skin = &model.materials[0];
        assert_eq!(skin.name, "Skin");
        assert_eq!(skin.base_color, [1.0, 0.5, 0.25, 1.0]);
        assert_eq!((skin.base_texture, skin.normal_texture, skin.emissive_texture), (Some(0), Some(1), Some(2)));
        assert_eq!((skin.metallic, skin.roughness, skin.emissive, skin.double_sided), (0.0, 0.75, Vec3::new(0.5, 0.0, 0.0), true));
        assert_eq!((skin.metal_rough_texture, skin.occlusion_texture, skin.occlusion_strength, skin.normal_scale), (Some(2), Some(0), 0.25, 0.5));
        let glass = &model.materials[1];
        assert_eq!((glass.name.as_str(), glass.alpha, glass.base_texture, glass.metallic), ("material_1", AlphaMode::Blend, None, 1.0));
        // Base color is in the vertex colors (a model looks right without materials).
        assert_eq!(model.mesh.vertices[0].color, Vec3::new(1.0, 0.5, 0.25));
        assert_eq!(model.mesh.vertices[1].uv, rail_math::Vec2::new(1.0, 0.0));

        // Images: from the buffer, a data URI, and a file (name decoded).
        let mut asked = Vec::new();
        let images = read_images(src.as_bytes(), &mut |u| {
            asked.push(u.to_string());
            (u == "glow map.png").then(|| b"\x89PNGglow".to_vec())
        })
        .unwrap();
        assert_eq!(images.len(), 3);
        assert_eq!((images[0].name.as_str(), images[0].mime.as_str(), images[0].bytes.as_slice()), ("skin", "image/png", b"\x89PNG\r\n\x1a\nfake".as_slice()));
        assert_eq!((images[1].mime.as_str(), images[1].bytes.len()), ("image/jpeg", 7));
        assert_eq!((images[2].mime.as_str(), images[2].bytes.as_slice()), ("image/png", b"\x89PNGglow".as_slice()));
        assert_eq!(asked, ["glow map.png"]);
        assert!(read_images(src.as_bytes(), &mut |_| None).is_err(), "a missing image file is an error");

        // A model without materials: one part, no materials, no images.
        let plain = import_model(skinned_gltf().as_bytes(), &mut |_| None).unwrap();
        assert_eq!(plain.parts, [ModelPart { first: 0, count: 3, material: None }]);
        assert!(plain.materials.is_empty());
        assert!(read_images(skinned_gltf().as_bytes(), &mut |_| None).unwrap().is_empty());
    }
}
