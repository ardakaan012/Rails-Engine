//! A rear sight for a rifle model: an AK-style tangent sight (base block,
//! leaf, slider and a U notch with two ears) on top of the receiver, made
//! of boxes in the gun's first material, plus an `aim` node at the bottom
//! of the notch: the eye looks over it and the front post's tip.
//!
//! Rifle space: origin in the middle of the pistol grip, barrel along -Z,
//! +Y up (as rifle_ak_01).

use crate::glb::{self, Glb};
use rail_assets::Value;

/// Where the notch is (rifle space): its bottom's height and its z.
pub struct Notch {
    pub y: f32,
    pub z: f32,
}

/// (center, half size) boxes of the sight, notch bottom at (0, y, z).
pub fn parts(n: &Notch) -> Vec<([f32; 3], [f32; 3])> {
    let (y, z) = (n.y, n.z);
    // The receiver's top under the sight (the boxes reach down into it).
    let floor = y - 0.0125;
    let mut v = vec![
        // Base block on the receiver, in front of the notch.
        ([0.0, floor + 0.0035, z + 0.025], [0.012, 0.0045, 0.025]),
        // Leaf: a thin plate from the base back to the notch.
        ([0.0, y - 0.0045, z + 0.017], [0.0095, 0.0015, 0.019]),
        // Slider (the range setting) on the leaf.
        ([0.0, y - 0.0035, z + 0.012], [0.0115, 0.0035, 0.004]),
        // Notch plate under the U.
        ([0.0, y - 0.004, z], [0.0105, 0.004, 0.002]),
    ];
    // The two ears beside the U (3 mm wide gap).
    for s in [-1.0f32, 1.0] {
        v.push(([s * 0.0068, y + 0.0015, z], [0.0037, 0.0015, 0.002]));
    }
    v
}

/// Positions, normals and indices of boxes.
pub fn boxes(parts: &[([f32; 3], [f32; 3])]) -> (Vec<f32>, Vec<f32>, Vec<u16>) {
    let (mut p, mut nrm, mut idx) = (Vec::new(), Vec::new(), Vec::new());
    for (c, h) in parts {
        for axis in 0..3 {
            for sign in [-1.0f32, 1.0] {
                let base = (p.len() / 3) as u16;
                let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
                for (a, b) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                    let mut q = *c;
                    q[axis] += sign * h[axis];
                    q[u] += a * h[u];
                    q[w] += b * h[w];
                    p.extend_from_slice(&q);
                    let mut n = [0.0; 3];
                    n[axis] = sign;
                    nrm.extend_from_slice(&n);
                }
                // Counter-clockwise seen from outside.
                if sign > 0.0 {
                    idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                } else {
                    idx.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
                }
            }
        }
    }
    (p, nrm, idx)
}

/// The front sight's tip: the highest point in the front fifth of the gun.
pub fn front_tip(g: &Glb, mesh: usize) -> Result<[f32; 3], String> {
    let prims: Vec<usize> = g.list("meshes").get(mesh).ok_or("no mesh")?.get("primitives").map_or(&[][..], |p| p.items()).iter().filter_map(|p| p.get("attributes")?.get("POSITION")?.as_usize()).collect();
    let mut all = Vec::new();
    for a in prims {
        let (f, _) = g.read_acc(a)?;
        all.extend(f.chunks(3).map(|c| [c[0] as f32, c[1] as f32, c[2] as f32]));
    }
    let zmin = all.iter().map(|p| p[2]).fold(f32::MAX, f32::min);
    let zmax = all.iter().map(|p| p[2]).fold(f32::MIN, f32::max);
    let front = zmin + (zmax - zmin) * 0.2;
    all.iter().filter(|p| p[2] <= front).copied().max_by(|a, b| a[1].total_cmp(&b[1])).ok_or_else(|| "empty mesh".into())
}

/// Add the sight to the mesh of the node named `node` (or the first mesh)
/// and an `aim` node under that node. Returns the front tip found.
pub fn add(input: &str, output: &str, node: &str, notch: &Notch) -> Result<[f32; 3], String> {
    let mut g = Glb::read(input)?;
    if g.list("nodes").iter().any(|n| n.get("name").and_then(|v| v.as_str()) == Some("aim")) {
        return Err(format!("{input} already has an aim node"));
    }
    let ni = g.list("nodes").iter().position(|n| n.get("name").and_then(|v| v.as_str()) == Some(node) && n.get("mesh").is_some()).or_else(|| g.list("nodes").iter().position(|n| n.get("mesh").is_some())).ok_or("no node with a mesh")?;
    let mesh = g.list("nodes")[ni].get("mesh").and_then(|m| m.as_usize()).ok_or("node without mesh")?;
    let tip = front_tip(&g, mesh)?;
    let material = g.list("meshes")[mesh].get("primitives").and_then(|p| p.items().first().cloned()).and_then(|p| p.get("material").cloned());
    let (p, nrm, idx) = boxes(&parts(notch));
    let pa = g.add_floats(&p, "VEC3");
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for c in p.chunks(3) {
        for k in 0..3 {
            lo[k] = lo[k].min(c[k]);
            hi[k] = hi[k].max(c[k]);
        }
    }
    if let Some(Value::Map(a)) = glb::list_mut(&mut g.json, "accessors").and_then(|l| l.get_mut(pa)) {
        glb::set(a, "min", Value::tup(&lo));
        glb::set(a, "max", Value::tup(&hi));
    }
    let na = g.add_floats(&nrm, "VEC3");
    let ib: Vec<u8> = idx.iter().flat_map(|i| i.to_le_bytes()).collect();
    let iv = g.add_view(&ib);
    let ia = glb::push(&mut g.json, "accessors", Value::Map(vec![("bufferView".into(), Value::num(iv as f64)), ("componentType".into(), Value::num(5123)), ("count".into(), Value::num(idx.len() as f64)), ("type".into(), Value::str("SCALAR"))]));
    let mut prim = vec![("attributes".into(), Value::Map(vec![("POSITION".into(), Value::num(pa as f64)), ("NORMAL".into(), Value::num(na as f64))])), ("indices".into(), Value::num(ia as f64))];
    if let Some(m) = material {
        prim.push(("material".into(), m));
    }
    if let Some(Value::Map(m)) = glb::list_mut(&mut g.json, "meshes").and_then(|l| l.get_mut(mesh)) {
        if let Some((_, Value::List(ps))) = m.iter_mut().find(|(k, _)| k == "primitives") {
            ps.push(Value::Map(prim));
        }
    }
    let aim = Value::Map(vec![("name".into(), Value::str("aim")), ("translation".into(), Value::tup(&[0.0, notch.y, notch.z]))]);
    let ai = glb::push(&mut g.json, "nodes", aim);
    if let Some(Value::Map(n)) = glb::list_mut(&mut g.json, "nodes").and_then(|l| l.get_mut(ni)) {
        match n.iter_mut().find(|(k, _)| k == "children") {
            Some((_, Value::List(c))) => c.push(Value::num(ai as f64)),
            _ => n.push(("children".into(), Value::List(vec![Value::num(ai as f64)]))),
        }
    }
    g.write(output)?;
    Ok(tip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notch_is_a_gap_between_two_ears_on_the_leaf() {
        let n = Notch { y: 0.0958, z: -0.235 };
        let ps = parts(&n);
        let (p, nrm, idx) = boxes(&ps);
        assert_eq!(p.len(), ps.len() * 24 * 3);
        assert_eq!(nrm.len(), p.len());
        assert_eq!(idx.len(), ps.len() * 36);
        // Nothing of the sight in the U: above the notch bottom, |x| < 1.5 mm.
        for c in p.chunks(3) {
            assert!(!(c[0].abs() < 0.0015 && c[1] > n.y + 1e-4 && (c[2] - n.z).abs() < 0.0019), "{c:?}");
        }
        // The ears reach above the notch bottom.
        assert!(p.chunks(3).any(|c| c[1] > n.y + 0.002));
        // Faces point out: the normal agrees with the winding.
        for t in idx.chunks(3) {
            let v = |i: u16| [p[i as usize * 3], p[i as usize * 3 + 1], p[i as usize * 3 + 2]];
            let (a, b, c) = (v(t[0]), v(t[1]), v(t[2]));
            let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let cr = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
            let nn = &nrm[t[0] as usize * 3..t[0] as usize * 3 + 3];
            assert!(cr[0] * nn[0] + cr[1] * nn[1] + cr[2] * nn[2] > 0.0);
        }
    }
}
