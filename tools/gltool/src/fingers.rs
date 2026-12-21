//! Finger bones for the soldiers: each glove finger (a separate piece of
//! the hand's mesh, skinned to `hand_r` / `hand_l`) gets its own bone, a
//! child of the hand, at the finger's base. The pose file's curls (the
//! "Soldier animation preview" page's finger values) are the rest pose, so
//! a finger bone at rest holds the rifle; animations turn it from there.
//! The 17 body bones keep their names, places and order.

use crate::glb::{self, Glb};
use rail_assets::Value;

pub const FINGERS: [&str; 5] = ["thumb", "index", "middle", "ring", "pinky"];

/// How a finger curls: thumbs about X, the others about Z, signs as the
/// preview page (the same as `bake_fingers.py`). Positive degrees curl.
pub fn curl_axis(side: char, thumb: bool) -> ([f64; 3], f64) {
    if thumb {
        ([1.0, 0.0, 0.0], -1.0)
    } else if side == 'r' {
        ([0.0, 0.0, 1.0], -1.0)
    } else {
        ([0.0, 0.0, 1.0], 1.0)
    }
}

pub fn rot(axis: [f64; 3], deg: f64) -> [[f64; 3]; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    let [x, y, z] = axis;
    let k = 1.0 - c;
    [
        [c + x * x * k, x * y * k - z * s, x * z * k + y * s],
        [y * x * k + z * s, c + y * y * k, y * z * k - x * s],
        [z * x * k - y * s, z * y * k + x * s, c + z * z * k],
    ]
}

fn apply(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

fn transpose(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    [0, 1, 2].map(|r| [m[0][r], m[1][r], m[2][r]])
}

/// The pose file's curl (degrees) of a finger, if it has one.
pub fn curl_of(pose: &Value, side: char, finger: &str) -> Option<f64> {
    let f = pose.get("fingers").unwrap_or(pose);
    f.get(&side.to_string())?.get(finger)?.as_f64()
}

struct Piece {
    verts: Vec<usize>,
    pivot: [f64; 3],
    z: f64,
    thumb: bool,
}

fn find(par: &mut [usize], mut x: usize) -> usize {
    while par[x] != x {
        par[x] = par[par[x]];
        x = par[x];
    }
    x
}

fn bounds(p: &[[f64; 3]], g: &[usize]) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for &i in g {
        for k in 0..3 {
            lo[k] = lo[k].min(p[i][k]);
            hi[k] = hi[k].max(p[i][k]);
        }
    }
    (lo, hi)
}

/// Base of a straight finger piece: the middle of its top.
fn base(p: &[[f64; 3]], g: &[usize]) -> [f64; 3] {
    let (lo, hi) = bounds(p, g);
    [(lo[0] + hi[0]) / 2.0, hi[1], (lo[2] + hi[2]) / 2.0]
}

pub struct Report {
    pub lines: Vec<String>,
}

/// Add the finger bones. `baked`: the input's fingers are already curled
/// by the pose (`bake_fingers.py`); otherwise they are straight and get
/// curled here.
pub fn rig(input: &str, output: &str, pose: &Value, baked: bool) -> Result<Report, String> {
    let mut g = Glb::read(input)?;
    let names: Vec<String> = g.list("nodes").iter().map(|n| n.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string()).collect();
    if names.iter().any(|n| n == "index_r") {
        return Err(format!("{input} already has finger bones"));
    }
    let mut parent = vec![None; names.len()];
    for (i, n) in g.list("nodes").iter().enumerate() {
        for c in n.get("children").map_or(&[][..], |c| c.items()) {
            if let Some(c) = c.as_usize() {
                parent[c] = Some(i);
            }
        }
    }
    let world = |g: &Glb, mut i: usize| -> Result<[f64; 3], String> {
        let mut p = [0.0; 3];
        loop {
            let n = &g.list("nodes")[i];
            if n.get("rotation").and_then(|r| r.floats::<4>()).is_some_and(|q| (q[3] - 1.0).abs() > 1e-6) || n.get("scale").is_some() {
                return Err(format!("bone '{}' is turned or scaled at rest: only straight skeletons are supported", names[i]));
            }
            if let Some(t) = n.get("translation").and_then(|t| t.floats::<3>()) {
                for k in 0..3 {
                    p[k] += t[k] as f64;
                }
            }
            match parent[i] {
                Some(q) => i = q,
                None => return Ok(p),
            }
        }
    };
    let skin = g.list("skins").first().ok_or("the model has no skin")?.clone();
    let joints: Vec<usize> = skin.get("joints").map_or(&[][..], |j| j.items()).iter().filter_map(|j| j.as_usize()).collect();
    let node_of = |name: &str| names.iter().position(|n| n == name);
    let hand_node = [node_of("hand_r").ok_or("no bone hand_r")?, node_of("hand_l").ok_or("no bone hand_l")?];
    let hand_joint = hand_node.map(|h| joints.iter().position(|&j| j == h));
    let [Some(hj_r), Some(hj_l)] = hand_joint else { return Err("hand bones are not in the skin".into()) };
    let hand_world = [world(&g, hand_node[0])?, world(&g, hand_node[1])?];

    // (primitive attributes, piece, side, finger index)
    let mut found: Vec<(usize, usize, usize, usize, char, usize, Piece)> = Vec::new();
    let prims: Vec<(usize, usize, usize, Option<usize>, usize)> = g
        .list("meshes")
        .iter()
        .flat_map(|m| m.get("primitives").map_or(&[][..], |p| p.items()).iter())
        .filter_map(|p| {
            let a = p.get("attributes")?;
            Some((a.get("POSITION")?.as_usize()?, a.get("JOINTS_0")?.as_usize()?, a.get("WEIGHTS_0")?.as_usize()?, a.get("NORMAL").and_then(|n| n.as_usize()), p.get("indices")?.as_usize()?))
        })
        .collect();
    for &(pos_a, j_a, w_a, n_a, idx_a) in &prims {
        let (pf, _) = g.read_acc(pos_a)?;
        let p: Vec<[f64; 3]> = pf.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
        let (jf, jn) = g.read_acc(j_a)?;
        let (wf, wn) = g.read_acc(w_a)?;
        let owner: Vec<usize> = (0..p.len())
            .map(|i| {
                let w = &wf[i * wn..i * wn + wn];
                let k = (0..wn).fold(0, |b, k| if w[k] > w[b] { k } else { b });
                jf[i * jn + k] as usize
            })
            .collect();
        if !owner.iter().any(|&o| o == hj_r || o == hj_l) {
            continue;
        }
        let (idx, _) = g.read_acc(idx_a)?;
        let mut par: Vec<usize> = (0..p.len()).collect();
        for t in idx.chunks(3) {
            let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
            let ra = find(&mut par, a);
            let rb = find(&mut par, b);
            par[ra] = rb;
            let rc = find(&mut par, c);
            let ra = find(&mut par, a);
            par[rc] = ra;
        }
        let mut seen = std::collections::HashMap::new();
        for (i, q) in p.iter().enumerate() {
            let key = q.map(|x| (x * 1e4).round() as i64);
            match seen.get(&key) {
                Some(&j) => {
                    let (ri, rj) = (find(&mut par, i), find(&mut par, j));
                    par[ri] = rj;
                }
                None => {
                    seen.insert(key, i);
                }
            }
        }
        let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
        for i in 0..p.len() {
            let r = find(&mut par, i);
            groups.entry(r).or_default().push(i);
        }
        for side in ['r', 'l'] {
            let hj = if side == 'r' { hj_r } else { hj_l };
            let mut pieces: Vec<Piece> = groups
                .values()
                .filter(|v| v.len() <= 120 && owner[v[0]] == hj)
                .map(|v| {
                    let (lo, hi) = bounds(&p, v);
                    let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
                    Piece { verts: v.clone(), pivot: base(&p, v), z: c[2], thumb: hi[1] - lo[1] < 0.066 && c[2].abs() > 0.04 }
                })
                .collect();
            if pieces.is_empty() {
                continue;
            }
            if baked && pieces.len() == 5 {
                // A curled thumb no longer looks like one. Try each piece as
                // the thumb: the others are then index..pinky from front to
                // back (they curl about Z, so their z does not change), and
                // the right guess straightens every finger (narrow in x).
                let straight_width = |x: &Piece, finger: &str, thumb: bool| -> f64 {
                    let deg = curl_of(pose, side, finger).unwrap_or(0.0);
                    let (axis, sign) = curl_axis(side, thumb);
                    let back = transpose(&rot(axis, deg * sign));
                    let t: Vec<[f64; 3]> = x.verts.iter().map(|&i| apply(&back, p[i])).collect();
                    let all: Vec<usize> = (0..t.len()).collect();
                    let (lo, hi) = bounds(&t, &all);
                    hi[0] - lo[0]
                };
                let mut best = (f64::MAX, 0);
                for t in 0..5 {
                    let mut rest: Vec<usize> = (0..5).filter(|&i| i != t).collect();
                    rest.sort_by(|&a, &b| pieces[a].z.total_cmp(&pieces[b].z));
                    let mut w = straight_width(&pieces[t], "thumb", true);
                    for (k, &i) in rest.iter().enumerate() {
                        w += straight_width(&pieces[i], FINGERS[k + 1], false);
                    }
                    if w < best.0 {
                        best = (w, t);
                    }
                }
                for (i, x) in pieces.iter_mut().enumerate() {
                    x.thumb = i == best.1;
                }
            }
            // Thumbs first, then the others from front to back (as the page).
            let mut order: Vec<Piece> = Vec::new();
            let (th, mut ot): (Vec<Piece>, Vec<Piece>) = pieces.drain(..).partition(|x| x.thumb);
            ot.sort_by(|a, b| a.z.total_cmp(&b.z));
            order.extend(th);
            order.extend(ot);
            for (fi, mut piece) in order.into_iter().enumerate() {
                let fi = fi.min(4);
                if found.iter().any(|f| f.4 == side && f.5 == fi) {
                    continue;
                }
                if baked {
                    // Undo the curl to find the straight finger's base: the
                    // base c is the turning point, so turning the curled
                    // piece back about c gives a piece whose base is c. A
                    // box's top middle moves with the piece, so
                    // base(Rᵀ(P − c) + c) = base(RᵀP) + c − Rᵀc = c, and
                    // c = R · base(RᵀP).
                    let deg = curl_of(pose, side, FINGERS[fi]).unwrap_or(0.0);
                    let (axis, sign) = curl_axis(side, piece.thumb);
                    let r = rot(axis, deg * sign);
                    let back = transpose(&r);
                    let turned: Vec<[f64; 3]> = piece.verts.iter().map(|&i| apply(&back, p[i])).collect();
                    let all: Vec<usize> = (0..turned.len()).collect();
                    let c = apply(&r, base(&turned, &all));
                    piece.pivot = c;
                }
                found.push((pos_a, j_a, w_a, n_a.unwrap_or(usize::MAX), side, fi, piece));
            }
        }
    }
    let mut report = Report { lines: Vec::new() };
    for side in ['r', 'l'] {
        let mut names_found: Vec<&str> = found.iter().filter(|f| f.4 == side).map(|f| FINGERS[f.5]).collect();
        names_found.sort();
        report.lines.push(format!("{}: {} fingers ({})", if side == 'r' { "right" } else { "left" }, names_found.len(), names_found.join(", ")));
    }
    if found.len() != 10 {
        return Err(format!("expected 5 fingers per hand, found {}: {}", found.len(), report.lines.join("; ")));
    }

    // New bones: children of the hands, at the finger bases.
    let mut ibm: Vec<f32> = match skin.get("inverseBindMatrices").and_then(|v| v.as_usize()) {
        Some(a) => g.read_acc(a)?.0.iter().map(|&x| x as f32).collect(),
        None => joints.iter().flat_map(|_| [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]).collect(),
    };
    let mut new_joints = joints.clone();
    let mut joint_of = Vec::new();
    for f in &found {
        let (side, fi, piece) = (f.4, f.5, &f.6);
        let h = if side == 'r' { 0 } else { 1 };
        let rel = [0, 1, 2].map(|k| (piece.pivot[k] - hand_world[h][k]) as f32);
        let node = Value::Map(vec![("name".into(), Value::str(&format!("{}_{side}", FINGERS[fi]))), ("translation".into(), Value::tup(&rel))]);
        let ni = glb::push(&mut g.json, "nodes", node);
        if let Some(Value::Map(hn)) = glb::list_mut(&mut g.json, "nodes").and_then(|l| l.get_mut(hand_node[h])) {
            match hn.iter_mut().find(|(k, _)| k == "children") {
                Some((_, Value::List(c))) => c.push(Value::num(ni as f64)),
                _ => hn.push(("children".into(), Value::List(vec![Value::num(ni as f64)]))),
            }
        }
        new_joints.push(ni);
        joint_of.push(new_joints.len() - 1);
        let pv = piece.pivot.map(|x| x as f32);
        ibm.extend_from_slice(&[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -pv[0], -pv[1], -pv[2], 1.0]);
    }
    let ibm_acc = g.add_floats(&ibm, "MAT4");
    if let Some(Value::Map(s)) = glb::list_mut(&mut g.json, "skins").and_then(|l| l.first_mut()) {
        glb::set(s, "joints", Value::List(new_joints.iter().map(|&j| Value::num(j as f64)).collect()));
        glb::set(s, "inverseBindMatrices", Value::num(ibm_acc as f64));
    }

    // Each finger piece follows only its bone; straight fingers are curled.
    for (k, f) in found.iter().enumerate() {
        let (pos_a, j_a, w_a, n_a, side, fi, piece) = (f.0, f.1, f.2, f.3, f.4, f.5, &f.6);
        let (_, wct, _) = { let (_, _, ct, _, _) = g.layout(w_a)?; ((), ct, ()) };
        let one = match wct {
            5121 => 255.0,
            5123 => 65535.0,
            _ => 1.0,
        };
        let m = if baked {
            None
        } else {
            let deg = curl_of(pose, side, FINGERS[fi]).unwrap_or(0.0);
            let (axis, sign) = curl_axis(side, piece.thumb);
            Some(rot(axis, deg * sign))
        };
        let (pf, _) = g.read_acc(pos_a)?;
        let nf = if n_a != usize::MAX { Some(g.read_acc(n_a)?.0) } else { None };
        for &i in &piece.verts {
            g.write_elem(j_a, i, &[joint_of[k] as f64, 0.0, 0.0, 0.0])?;
            g.write_elem(w_a, i, &[one, 0.0, 0.0, 0.0])?;
            if let Some(m) = &m {
                let c = piece.pivot;
                let d = [pf[3 * i] - c[0], pf[3 * i + 1] - c[1], pf[3 * i + 2] - c[2]];
                let r = apply(m, d);
                g.write_elem(pos_a, i, &[r[0] + c[0], r[1] + c[1], r[2] + c[2]])?;
                if let Some(nf) = &nf {
                    g.write_elem(n_a, i, &apply(m, [nf[3 * i], nf[3 * i + 1], nf[3 * i + 2]]))?;
                }
            }
        }
    }
    // Bounds of the moved positions.
    let pos_accs: Vec<usize> = found.iter().map(|f| f.0).collect();
    for a in pos_accs {
        let (pf, _) = g.read_acc(a)?;
        let mut lo = [f64::MAX; 3];
        let mut hi = [f64::MIN; 3];
        for c in pf.chunks(3) {
            for k in 0..3 {
                lo[k] = lo[k].min(c[k]);
                hi[k] = hi[k].max(c[k]);
            }
        }
        if let Some(Value::Map(acc)) = glb::list_mut(&mut g.json, "accessors").and_then(|l| l.get_mut(a)) {
            glb::set(acc, "min", Value::tup(&lo.map(|x| x as f32)));
            glb::set(acc, "max", Value::tup(&hi.map(|x| x as f32)));
        }
    }
    g.write(output)?;
    Ok(report)
}
