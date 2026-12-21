//! The texture sets: each is a function from a point on the tile (u, v in
//! 0..1) to its surface. Colors are sRGB 0..1; height 0..1 (higher =
//! nearer the viewer), roughness and metallic 0..1, alpha 0..1.

use crate::noise::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Texel {
    pub albedo: [f32; 3],
    pub height: f32,
    pub rough: f32,
    pub metal: f32,
    pub alpha: f32,
}

impl Texel {
    fn new(albedo: [f32; 3], height: f32, rough: f32) -> Texel {
        Texel { albedo, height, rough, metal: 0.0, alpha: 1.0 }
    }
}

/// What a set is and how its material is set up.
pub struct Set {
    pub name: &'static str,
    pub texel: fn(f32, f32) -> Texel,
    /// How strongly the height bends the normal map.
    pub bump: f32,
    /// Plant cards: cut-out, double-sided, swaying.
    pub card: bool,
    /// The material's wind (cards only) and how often it repeats per mesh
    /// UV (1 = once).
    pub wind: f32,
    pub uv_scale: f32,
}

pub fn all() -> Vec<Set> {
    let s = |name, texel, bump, uv_scale| Set { name, texel, bump, card: false, wind: 0.0, uv_scale };
    vec![
        s("concrete", concrete, 3.0, 1.0),
        s("plaster", plaster, 4.0, 1.0),
        s("rust", rust, 3.0, 1.0),
        s("dirt", dirt, 4.0, 1.0),
        s("wood", wood, 4.0, 1.0),
        s("grass_ground", grass_ground, 3.0, 1.0),
        s("asphalt", asphalt, 3.0, 1.0),
        s("bark", bark, 6.0, 1.0),
        s("brick", brick, 5.0, 1.0),
        Set { name: "grass_card", texel: grass_card, bump: 1.0, card: true, wind: 0.35, uv_scale: 1.0 },
        Set { name: "leaves_card", texel: leaves_card, bump: 2.0, card: true, wind: 0.12, uv_scale: 1.0 },
    ]
}

/// Thin dark lines along cell edges (cracks), 0..1.
fn cracks(u: f32, v: f32, period: i32, seed: u32, width: f32) -> f32 {
    // Warp so the cracks wander.
    let wu = u + (fbm(u, v, 4, 3, seed + 7) - 0.5) * 0.08;
    let wv = v + (fbm(u, v, 4, 3, seed + 9) - 0.5) * 0.08;
    let (f1, f2, _) = worley(wu.rem_euclid(1.0), wv.rem_euclid(1.0), period, seed);
    let edge = 1.0 - smoothstep(0.0, width, f2 - f1);
    // Only some edges crack.
    edge * smoothstep(0.45, 0.6, fbm(u, v, 3, 2, seed + 3))
}

fn concrete(u: f32, v: f32) -> Texel {
    let base = fbm(u, v, 4, 6, 11);
    let fine = value(u, v, 128, 12);
    // Rain streaks: noise stretched down the wall.
    let streak = fbm(u, v * 0.25, 24, 3, 13);
    let stain = smoothstep(0.55, 0.8, fbm(u, v, 3, 4, 14));
    let (f1, _, _) = worley(u, v, 40, 15);
    let pit = 1.0 - smoothstep(0.0, 0.12, f1);
    let crack = cracks(u, v, 3, 16, 0.025);
    let mut c = mix3([0.50, 0.50, 0.48], [0.62, 0.62, 0.60], base);
    c = mul3(c, 0.92 + fine * 0.12 - streak * 0.18);
    c = mix3(c, [0.34, 0.35, 0.30], stain * 0.5);
    c = mul3(c, 1.0 - pit * 0.35 - crack * 0.55);
    let h = 0.6 + base * 0.15 + fine * 0.05 - pit * 0.25 - crack * 0.4;
    Texel::new(c, h, 0.92 - stain * 0.1)
}

/// Bricks: (mortar 0..1, brick id 0..1, inside the brick 0..1).
fn brick_pattern(u: f32, v: f32, cols: f32, rows: f32) -> (f32, f32, f32) {
    let y = v * rows;
    let row = y.floor();
    let x = u * cols + if row as i32 % 2 == 1 { 0.5 } else { 0.0 };
    let (fx, fy) = (x - x.floor(), y - row);
    let m = 0.06;
    let d = fx.min(1.0 - fx) * (rows / cols) * 2.0;
    let e = fy.min(1.0 - fy);
    let mortar = 1.0 - smoothstep(0.0, m, d.min(e));
    let id = rand2((x.floor() as i32).rem_euclid(cols as i32), row as i32, 77);
    (mortar, id, d.min(e))
}

fn brick(u: f32, v: f32) -> Texel {
    let (mortar, id, inside) = brick_pattern(u, v, 4.0, 16.0);
    let n = fbm(u, v, 16, 4, 21);
    let dirt = smoothstep(0.5, 0.8, fbm(u, v, 3, 4, 22));
    let mut c = mix3([0.46, 0.22, 0.16], [0.56, 0.30, 0.22], id);
    c = mul3(c, 0.85 + n * 0.3);
    c = mix3(c, [0.62, 0.60, 0.55], mortar);
    c = mix3(c, [0.25, 0.22, 0.18], dirt * 0.45);
    let h = (1.0 - mortar) * (0.7 + smoothstep(0.0, 0.1, inside) * 0.1 + n * 0.1) + mortar * 0.35;
    Texel::new(c, h, 0.9)
}

fn plaster(u: f32, v: f32) -> Texel {
    // Faded Soviet paint: pale green-blue below, chalky white above.
    let peel = fbm(u, v, 4, 6, 31);
    let edge = smoothstep(0.58, 0.62, peel);
    let paint_n = fbm(u, v, 8, 5, 32);
    let dirt = smoothstep(0.4, 0.9, fbm(u, v * 0.3, 6, 4, 33)) * (0.4 + v * 0.6);
    let mut c = mix3([0.55, 0.64, 0.60], [0.70, 0.74, 0.70], paint_n);
    c = mix3(c, [0.36, 0.38, 0.33], dirt * 0.5);
    let b = brick(u, v);
    let crack = cracks(u, v, 4, 34, 0.02) * (1.0 - edge);
    let c = mix3(mul3(c, 1.0 - crack * 0.5), b.albedo, edge);
    // The plaster's broken rim is a little raised and lighter.
    let rim = smoothstep(0.54, 0.58, peel) * (1.0 - edge);
    let c = mix3(c, [0.78, 0.76, 0.70], rim * 0.4);
    let h = (1.0 - edge) * (0.85 + paint_n * 0.05 - crack * 0.3) + edge * b.height * 0.55;
    Texel::new(c, h, 0.85 + edge * 0.05)
}

fn rust(u: f32, v: f32) -> Texel {
    let n = fbm(u, v, 4, 6, 41);
    let r = smoothstep(0.48, 0.62, n + (fbm(u, v * 0.3, 8, 3, 42) - 0.5) * 0.3 * v);
    let grain = value(u, v, 256, 43);
    let paint = mix3([0.30, 0.38, 0.33], [0.38, 0.45, 0.40], fbm(u, v, 16, 3, 44));
    let rc = mix3([0.30, 0.13, 0.06], [0.55, 0.28, 0.10], fbm(u, v, 32, 4, 45) * 0.7 + grain * 0.3);
    let c = mix3(paint, rc, r);
    let h = (1.0 - r) * 0.7 + r * (0.5 + grain * 0.15 + n * 0.1);
    Texel { albedo: c, height: h, rough: 0.55 + r * 0.4, metal: (1.0 - r) * 0.0 + r * 0.15 + (1.0 - smoothstep(0.0, 0.05, (n - 0.47).abs())) * 0.5, alpha: 1.0 }
}

fn dirt(u: f32, v: f32) -> Texel {
    let n = fbm(u, v, 4, 6, 51);
    let wet = smoothstep(0.55, 0.75, fbm(u, v, 3, 4, 52));
    let (f1, f2, id) = worley(u, v, 24, 53);
    let stone = smoothstep(0.35, 0.2, f1) * smoothstep(0.55, 0.9, id);
    let fine = value(u, v, 200, 54);
    let mut c = mix3([0.30, 0.25, 0.19], [0.42, 0.36, 0.27], n);
    c = mul3(c, 0.88 + fine * 0.24);
    c = mix3(c, [0.20, 0.17, 0.13], wet * 0.6);
    c = mix3(c, mix3([0.40, 0.39, 0.36], [0.55, 0.53, 0.49], id), stone);
    let h = 0.4 + n * 0.25 + fine * 0.05 + stone * (0.25 + (f2 - f1) * 0.1) - wet * 0.08;
    Texel::new(c, h, 0.95 - wet * 0.35)
}

fn wood(u: f32, v: f32) -> Texel {
    // Weathered planks across the tile.
    let rows = 6.0;
    let y = v * rows;
    let plank = y.floor();
    let fy = y - plank;
    let id = rand2(plank as i32, 0, 61);
    let shift = id * 3.0;
    let grain_n = fbm((u + shift).rem_euclid(1.0), v, 4, 4, 62);
    let ring = ((fy * 6.0 + grain_n * 8.0 + (u * 40.0 + shift * 10.0).sin() * 0.15) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
    let fibre = value((u + shift).rem_euclid(1.0), v * 0.05, 400, 63);
    let gap = 1.0 - smoothstep(0.0, 0.05, fy.min(1.0 - fy));
    // Cross joints in some planks.
    let jx = (u + id).rem_euclid(1.0);
    let joint = 1.0 - smoothstep(0.0, 0.006, (jx - 0.5).abs());
    let grey = smoothstep(0.3, 0.8, fbm(u, v, 3, 4, 64));
    let mut c = mix3([0.36, 0.27, 0.19], [0.47, 0.37, 0.27], ring * 0.6 + fibre * 0.4);
    c = mix3(c, [0.45, 0.43, 0.40], grey * 0.7);
    c = mul3(c, 0.85 + id * 0.25);
    c = mul3(c, 1.0 - (gap + joint).min(1.0) * 0.8);
    let h = 0.7 + ring * 0.06 + fibre * 0.08 - (gap + joint).min(1.0) * 0.6;
    Texel::new(c, h, 0.85)
}

fn grass_ground(u: f32, v: f32) -> Texel {
    let d = dirt(u, v);
    let cover = smoothstep(0.35, 0.6, fbm(u, v, 4, 5, 71));
    // Short blades: fine noise stretched one way, then another.
    let b1 = value(u, v * 0.2, 256, 72);
    let b2 = value(u * 0.2, v, 256, 73);
    let blade = smoothstep(0.55, 0.85, b1.max(b2));
    let dry = fbm(u, v, 6, 4, 74);
    let g = mix3([0.30, 0.32, 0.16], [0.52, 0.48, 0.26], dry);
    let g = mul3(g, 0.7 + blade * 0.45);
    let c = mix3(d.albedo, g, cover * (0.6 + blade * 0.4));
    let h = d.height * (1.0 - cover) + cover * (0.6 + blade * 0.3);
    Texel::new(c, h, 0.95)
}

fn asphalt(u: f32, v: f32) -> Texel {
    let n = fbm(u, v, 4, 6, 81);
    let fine = value(u, v, 256, 82);
    let (f1, _, id) = worley(u, v, 96, 83);
    let stone = smoothstep(0.3, 0.1, f1) * id;
    let crack = cracks(u, v, 3, 84, 0.03);
    let patch = smoothstep(0.62, 0.66, fbm(u, v, 2, 3, 85));
    let mut c = mix3([0.20, 0.20, 0.20], [0.30, 0.30, 0.29], n);
    c = mix3(c, [0.42, 0.41, 0.39], stone * 0.6 + fine * 0.15);
    c = mix3(c, [0.13, 0.13, 0.13], patch * 0.8);
    c = mul3(c, 1.0 - crack * 0.6);
    // Grass in the cracks.
    let weed = crack * smoothstep(0.5, 0.7, fbm(u, v, 8, 3, 86));
    let c = mix3(c, [0.30, 0.33, 0.17], weed);
    let h = 0.6 + n * 0.1 + stone * 0.1 + fine * 0.05 - crack * 0.4 + patch * 0.03;
    Texel::new(c, h, 0.9 - patch * 0.15)
}

fn bark(u: f32, v: f32) -> Texel {
    // Ridges running up the trunk (v), broken into plates.
    let warp = (fbm(u, v, 4, 4, 91) - 0.5) * 0.15;
    let ridge = (((u + warp) * 12.0).rem_euclid(1.0) - 0.5).abs() * 2.0;
    let plates = value(u * 0.5, v, 24, 92);
    let fine = value(u, v, 160, 93);
    let h = (1.0 - ridge).powf(0.6) * 0.6 + plates * 0.25 + fine * 0.1;
    let moss = smoothstep(0.55, 0.8, fbm(u, v, 4, 4, 94)) * smoothstep(0.4, 0.7, h);
    let mut c = mix3([0.20, 0.17, 0.14], [0.40, 0.36, 0.31], h);
    c = mix3(c, [0.28, 0.32, 0.18], moss * 0.6);
    Texel::new(c, h, 0.95)
}

/// A card of dry grass blades growing from the bottom edge (cut out by
/// alpha; the card's bottom is v = 1).
fn grass_card(u: f32, v: f32) -> Texel {
    let up = 1.0 - v;
    let mut best: Option<(f32, f32)> = None;
    for k in 0..48 {
        let seed = k as u32;
        let x0 = 0.04 + rand2(k, 0, 101) * 0.92;
        let height = 0.45 + rand2(k, 1, 102) * 0.55;
        if up > height {
            continue;
        }
        let t = up / height;
        let lean = (rand2(k, 2, 103) - 0.5) * 0.35;
        let x = x0 + lean * t * t;
        let width = 0.012 * (1.0 - t * 0.9) + 0.002;
        let dx = (u - x).abs();
        if dx < width {
            let shade = rand2(seed as i32, 3, 104) * 0.5 + t * 0.5;
            if best.is_none_or(|(_, s)| shade > s) {
                best = Some((dx / width, shade));
            }
        }
    }
    match best {
        Some((d, shade)) => {
            let dry = rand2((u * 97.0) as i32, 0, 105) * 0.2;
            let c = mix3([0.28, 0.30, 0.14], [0.62, 0.56, 0.32], shade * 0.8 + dry);
            Texel { albedo: mul3(c, 0.8 + (1.0 - d) * 0.25), height: 1.0 - d * 0.5, rough: 0.8, metal: 0.0, alpha: 1.0 }
        }
        None => Texel { albedo: [0.35, 0.36, 0.2], height: 0.0, rough: 1.0, metal: 0.0, alpha: 0.0 },
    }
}

/// A card of leaves for bushes and tree crowns (cut out by alpha).
fn leaves_card(u: f32, v: f32) -> Texel {
    let mut best: Option<(f32, f32)> = None;
    for k in 0..320 {
        let (cx, cy) = (rand2(k, 0, 111), rand2(k, 1, 112));
        // Keep the clusters round, inside the card.
        if ((cx - 0.5).powi(2) + (cy - 0.5).powi(2)).sqrt() > 0.42 {
            continue;
        }
        let a = rand2(k, 2, 113) * std::f32::consts::TAU;
        let (s, c) = a.sin_cos();
        let (dx, dy) = (u - cx, v - cy);
        let (x, y) = (dx * c + dy * s, -dx * s + dy * c);
        let (len, wid) = (0.04 + rand2(k, 3, 114) * 0.03, 0.016 + rand2(k, 4, 115) * 0.01);
        // A leaf: pointed at both ends.
        let t = x / len;
        if t.abs() >= 1.0 {
            continue;
        }
        let half = wid * (1.0 - t * t);
        if y.abs() < half {
            let shade = rand2(k, 5, 116);
            if best.is_none_or(|(_, s)| shade > s) {
                best = Some(((y / half).abs(), shade));
            }
        }
    }
    match best {
        Some((d, shade)) => {
            let c = mix3([0.18, 0.22, 0.10], [0.42, 0.42, 0.20], shade);
            let vein = 1.0 - smoothstep(0.0, 0.12, d);
            Texel { albedo: mix3(mul3(c, 0.85 + (1.0 - d) * 0.2), [0.50, 0.48, 0.30], vein * 0.3), height: 1.0 - d * 0.4 + vein * 0.1, rough: 0.7, metal: 0.0, alpha: 1.0 }
        }
        None => Texel { albedo: [0.25, 0.28, 0.14], height: 0.0, rough: 1.0, metal: 0.0, alpha: 0.0 },
    }
}
