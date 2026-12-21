// Rail GPU backend: meshes lit per pixel, textures with cut-out holes,
// see-through surfaces as a dither of holes, normal maps, sun shadows (a
// depth map, filtered comparison; soft with several taps), the vision mask,
// distance fog, and the sky. Writes HDR color (post.wgsl tone maps it).
//
// Two looks (Globals.look0.x):
// - classic: colors and light as the software renderer adds them, clamped;
// - filmic: colors taken as sRGB and lit in linear light with physically
//   based highlights (GGX), unclamped (tone mapped afterwards).

struct Globals {
    view_proj: mat4x4<f32>,
    light_vp: mat4x4<f32>,
    eye: vec4<f32>,
    // xyz: towards the sun; w: shadows on.
    light_dir: vec4<f32>,
    // xyz: sun color; w: shadow depth bias.
    light_color: vec4<f32>,
    // xyz: ambient; w: shadow map size.
    ambient: vec4<f32>,
    // xyz: fog color; w: fog on.
    fog_color: vec4<f32>,
    // fog start, 1 / fog range, viewport width, viewport height.
    fog: vec4<f32>,
    // Vision mask: origin xz, direction xz / cos half angle, range, near radius, dim / on.
    vis0: vec4<f32>,
    vis1: vec4<f32>,
    vis_on: vec4<f32>,
    // Sky: camera forward (w: kind 0 none, 1 gradient, 2 panorama), right × tan
    // (w: energy), up × tan (w: cos of the sun's radius, ≥ 1: no disk).
    sky_fwd: vec4<f32>,
    sky_right: vec4<f32>,
    sky_up: vec4<f32>,
    sky_top: vec4<f32>,
    sky_horizon: vec4<f32>,
    sky_ground: vec4<f32>,
    sun_color: vec4<f32>,
    // filmic (0/1), sky ambient on (0/1), shadow softness (texels),
    // a shadow-map texel's size in meters.
    look0: vec4<f32>,
    // Sky ambient (already scaled): from above, at the horizon, from below.
    amb_up: vec4<f32>,
    amb_horizon: vec4<f32>,
    amb_down: vec4<f32>,
    // x: how many omni / spot lights; y: the reflection cube shows the sky.
    local_count: vec4<f32>,
    // Per light: position + range, color, direction + cos outer, cos inner
    // + its spot shadow map (-1: none).
    locals: array<vec4<f32>, 64>,
    // The omni/spot shadow maps' view-projections (an omni light: six in a
    // row, the cube's faces +X, -X, +Y, -Y, +Z, -Z).
    spot_vp: array<mat4x4<f32>, 16>,
    // Height fog: color + density (0: off); height, falloff, start, sun
    // glow; volumetric strength, how far the sky's fog reaches.
    hfog0: vec4<f32>,
    hfog1: vec4<f32>,
    hfog2: vec4<f32>,
    // Clip space → world.
    inv_view_proj: mat4x4<f32>,
    // Wind: direction x, z, strength, phase (time × speed).
    wind: vec4<f32>,
};

struct Draw {
    model: mat4x4<f32>,
    normal_m: mat4x4<f32>,
    // xyz: tint; w: opacity 0..255.
    tint: vec4<f32>,
    // xyz: emission; w: roughness.
    emission: vec4<f32>,
    // metallic, uv scale x, uv scale y, shading (0 flat, 1 vertex, 2 unlit).
    params: vec4<f32>,
    // x: textured, y: normal map, zw: uv offset.
    flags: vec4<f32>,
    // Its own ambient light (light probes): from above, the sides, below;
    // w = 1 when used.
    amb_up: vec4<f32>,
    amb_side: vec4<f32>,
    amb_down: vec4<f32>,
    // Material textures: metallic-roughness on, occlusion strength (0:
    // none), emission texture on, normal map strength.
    pbr: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_smp: sampler_comparison;
@group(0) @binding(3) var spot_maps: texture_depth_2d_array;
@group(0) @binding(4) var env_cube: texture_cube<f32>;
@group(0) @binding(5) var env_smp: sampler;
@group(1) @binding(0) var<uniform> d: Draw;
@group(2) @binding(0) var tex: texture_2d<f32>;
@group(2) @binding(1) var smp: sampler;
@group(3) @binding(0) var ntex: texture_2d<f32>;
@group(3) @binding(1) var nsmp: sampler;
@group(3) @binding(3) var mrtex: texture_2d<f32>;
@group(3) @binding(4) var aotex: texture_2d<f32>;
@group(3) @binding(5) var emtex: texture_2d<f32>;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
    // This copy's model matrix and normal matrix (instanced drawing: the
    // copies of a MultiMesh in one draw; a single mesh is one copy).
    @location(4) m0: vec4<f32>,
    @location(5) m1: vec4<f32>,
    @location(6) m2: vec4<f32>,
    @location(7) m3: vec4<f32>,
    @location(8) n0: vec4<f32>,
    @location(9) n1: vec4<f32>,
    @location(10) n2: vec4<f32>,
    // Tangent (xyz) and handedness (w); zero: none.
    @location(11) tangent: vec4<f32>,
};

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) depth: f32,
    @location(5) tangent: vec4<f32>,
};

@vertex
fn vs_main(v: VIn) -> VOut {
    var o: VOut;
    let model = mat4x4<f32>(v.m0, v.m1, v.m2, v.m3);
    let w = model * vec4<f32>(v.pos, 1.0);
    // Wind: the higher above its origin, the more it sways (amb_side.w:
    // the material's wind per meter).
    let sw = w.xyz + sway(model[3].xyz, (w.y - model[3].y) * d.amb_side.w, g.wind);
    o.world = sw;
    o.clip = g.view_proj * vec4<f32>(sw, 1.0);
    o.normal = mat3x3<f32>(v.n0.xyz, v.n1.xyz, v.n2.xyz) * v.normal;
    o.color = v.color * d.tint.xyz;
    o.uv = v.uv * d.params.yz + d.flags.zw;
    o.depth = o.clip.w;
    o.tangent = vec4<f32>((model * vec4<f32>(v.tangent.xyz, 0.0)).xyz, v.tangent.w);
    return o;
}

// How far wind moves a point `h` (height × the material's wind) above an
// origin (as rail_render::Wind::sway).
fn sway(origin: vec3<f32>, h: f32, wind: vec4<f32>) -> vec3<f32> {
    if (wind.z <= 0.0 || h <= 0.0) {
        return vec3<f32>(0.0);
    }
    let ph = origin.x * 0.13 + origin.z * 0.17;
    let t = wind.w;
    let s = sin(t + ph) * 0.6 + sin(t * 2.3 + ph * 1.7) * 0.25 + 0.35;
    let k = wind.z * s * h * h;
    return vec3<f32>(wind.x * k, -0.25 * abs(k), wind.y * k);
}

// The software renderer's 4×4 dither thresholds (0..255).
fn bayer(x: u32, y: u32) -> f32 {
    var t = array<f32, 16>(8.0, 136.0, 40.0, 168.0, 200.0, 72.0, 232.0, 104.0, 56.0, 184.0, 24.0, 152.0, 248.0, 120.0, 216.0, 88.0);
    return t[(y & 3u) * 4u + (x & 3u)];
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((max(c, vec3<f32>(0.0)) + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn filmic() -> bool {
    return g.look0.x > 0.5;
}

// A color as the current look lights it (linear in the filmic look).
fn lin(c: vec3<f32>) -> vec3<f32> {
    return select(c, to_linear(c), filmic());
}

const POISSON = array<vec2<f32>, 12>(
    vec2<f32>(-0.326, -0.406), vec2<f32>(-0.840, -0.074), vec2<f32>(-0.696, 0.457), vec2<f32>(-0.203, 0.621),
    vec2<f32>(0.962, -0.195), vec2<f32>(0.473, -0.480), vec2<f32>(0.519, 0.767), vec2<f32>(0.185, -0.893),
    vec2<f32>(0.507, 0.064), vec2<f32>(0.896, 0.412), vec2<f32>(-0.322, -0.933), vec2<f32>(-0.792, -0.598),
);

// 1 = in the sun, 0 = in shadow. Each tap is a 2×2 filtered comparison;
// with softness, 12 taps spread over that many texels (turned per pixel).
fn sun_visible(world_at: vec3<f32>, face: vec3<f32>, pix: vec2<f32>) -> f32 {
    // Look up a little off the surface, towards the light (normal offset):
    // no self-shadowing specks on surfaces that face away from or along it.
    let toward = face * select(-1.0, 1.0, dot(face, g.light_dir.xyz) >= 0.0);
    let world = world_at + toward * (g.look0.w * (1.0 + g.look0.z));
    let lp = g.light_vp * vec4<f32>(world, 1.0);
    let uv = vec2<f32>(lp.x * 0.5 + 0.5, 0.5 - lp.y * 0.5);
    let inside = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && lp.z <= 1.0;
    let z = lp.z - g.light_color.w;
    let soft = g.look0.z;
    var s = 0.0;
    if (soft > 0.01) {
        let r = soft / max(g.ambient.w, 1.0);
        let a = fract(sin(dot(pix, vec2<f32>(12.9898, 78.233))) * 43758.547) * 6.2831853;
        let rot = mat2x2<f32>(cos(a), sin(a), -sin(a), cos(a));
        for (var k = 0; k < 12; k++) {
            let o = rot * POISSON[k] * r;
            s += textureSampleCompareLevel(shadow_map, shadow_smp, clamp(uv + o, vec2<f32>(0.0), vec2<f32>(1.0)), z);
        }
        s = s / 12.0;
    } else {
        s = textureSampleCompareLevel(shadow_map, shadow_smp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), z);
    }
    return select(1.0, s, inside && g.light_dir.w > 0.5);
}

// Ambient light for a surface facing n: the flat ambient, or the sky's.
fn ambient_for(n: vec3<f32>) -> vec3<f32> {
    if (g.look0.y < 0.5) {
        return lin(g.ambient.xyz);
    }
    let y = clamp(n.y, -1.0, 1.0);
    let c = select(mix(g.amb_horizon.xyz, g.amb_down.xyz, -y), mix(g.amb_horizon.xyz, g.amb_up.xyz, y), y >= 0.0);
    return lin(c);
}

// Ambient light for this draw's surface facing n: its light probes', or
// the frame's.
fn ambient_here(n: vec3<f32>) -> vec3<f32> {
    if (d.amb_up.w < 0.5) {
        return ambient_for(n);
    }
    let y = clamp(n.y, -1.0, 1.0);
    let c = select(mix(d.amb_side.xyz, d.amb_down.xyz, -y), mix(d.amb_side.xyz, d.amb_up.xyz, y), y >= 0.0);
    return lin(c);
}

// 1 = lit by spot light shadow map `slot`, 0 = in its shadow (2×2
// filtered, plus four taps around for a soft edge). The point is moved a
// little off the surface toward the light, more the farther it is.
fn spot_visible(slot: u32, p: vec3<f32>, n: vec3<f32>, l: vec3<f32>, dist: f32) -> f32 {
    let off = select(-n, n, dot(n, l) >= 0.0) * (0.02 + dist * 0.01);
    let lp = g.spot_vp[slot] * vec4<f32>(p + off, 1.0);
    if (lp.w <= 1e-5) {
        return 1.0;
    }
    let q = lp.xyz / lp.w;
    let uv = vec2<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || q.z > 1.0) {
        return 1.0;
    }
    let z = q.z - 0.0005;
    let t = 1.0 / 1024.0;
    var s = textureSampleCompareLevel(spot_maps, shadow_smp, uv, slot, z) * 2.0;
    s += textureSampleCompareLevel(spot_maps, shadow_smp, uv + vec2<f32>(t, t), slot, z);
    s += textureSampleCompareLevel(spot_maps, shadow_smp, uv + vec2<f32>(-t, t), slot, z);
    s += textureSampleCompareLevel(spot_maps, shadow_smp, uv + vec2<f32>(t, -t), slot, z);
    s += textureSampleCompareLevel(spot_maps, shadow_smp, uv + vec2<f32>(-t, -t), slot, z);
    return s / 6.0;
}

// Diffuse light from the omni and spot lights on a surface at p facing n
// (distance falloff, cone edge for spots; as rail_render::LocalLight).
fn local_diffuse(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    let count = u32(g.local_count.x);
    for (var i = 0u; i < count; i = i + 1u) {
        let pr = g.locals[i * 4u];
        let d = p - pr.xyz;
        let dist = length(d);
        if (dist >= pr.w) {
            continue;
        }
        let t = 1.0 - dist / pr.w;
        var k = t * t;
        let dc = g.locals[i * 4u + 2u];
        if (dc.w > -1.5 && dist > 1e-6) {
            let c = dot(d / dist, dc.xyz);
            let inner = g.locals[i * 4u + 3u].x;
            let e = clamp((c - dc.w) / max(inner - dc.w, 1e-4), 0.0, 1.0);
            k = k * e * e * (3.0 - 2.0 * e);
        }
        let l = -d / max(dist, 1e-6);
        let slot = g.locals[i * 4u + 3u].y;
        if (slot > -0.5 && k > 0.0) {
            var map = u32(slot);
            if (dc.w <= -1.5) {
                // Omni: the cube face the point is on.
                let a = abs(d);
                if (a.x >= a.y && a.x >= a.z) {
                    map = map + select(1u, 0u, d.x > 0.0);
                } else if (a.y >= a.z) {
                    map = map + select(3u, 2u, d.y > 0.0);
                } else {
                    map = map + select(5u, 4u, d.z > 0.0);
                }
            }
            k = k * spot_visible(map, p, n, l, dist);
        }
        sum = sum + lin(g.locals[i * 4u + 1u].xyz) * (k * max(dot(n, l), 0.0));
    }
    return sum;
}

// ---------------------------------------------------------------- height fog
// As rail_render::HeightFog: density × e^(-falloff × (y - height)) per
// meter from `start` on, integrated along the ray.

fn fog_depth(y0: f32, dy: f32, len: f32) -> f32 {
    let base = g.hfog0.w * exp(clamp(-g.hfog1.y * (y0 - g.hfog1.x), -40.0, 40.0));
    let fy = g.hfog1.y * dy;
    var k = 1.0;
    if (abs(fy) > 1e-4) {
        k = (1.0 - exp(clamp(-fy, -40.0, 40.0))) / fy;
    }
    return base * len * k;
}

// How much fog (0..1) between the eye and p.
fn fog_amount(p: vec3<f32>) -> f32 {
    if (g.hfog0.w <= 0.0) {
        return 0.0;
    }
    let d = p - g.eye.xyz;
    let dist = length(d);
    if (dist <= g.hfog1.z) {
        return 0.0;
    }
    let s = g.hfog1.z / dist;
    let a = g.eye.xyz + d * s;
    return 1.0 - exp(-fog_depth(a.y, d.y * (1.0 - s), dist - g.hfog1.z));
}

// The fog's color looking along dir: brighter toward the sun.
fn fog_color(dir: vec3<f32>) -> vec3<f32> {
    var k = max(dot(dir, g.light_dir.xyz), 0.0);
    k = k * k;
    k = k * k;
    k = k * k;
    return lin(min(g.hfog0.xyz + g.sun_color.xyz * (k * g.hfog1.w), vec3<f32>(1.0)));
}

fn apply_fog(col: vec3<f32>, p: vec3<f32>) -> vec3<f32> {
    let f = fog_amount(p);
    if (f <= 0.0) {
        return col;
    }
    return mix(col, fog_color(normalize(p - g.eye.xyz)), f);
}

// The split-sum environment term (Karis' fit, no lookup table): how much of
// the prefiltered reflection reaches the eye.
fn env_brdf(f0: vec3<f32>, rough: f32, nv: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = rough * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

// GGX highlight (Cook-Torrance) times π, so a lit white matte surface is as
// bright as the classic look's.
fn ggx(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, rough: f32, f0: vec3<f32>) -> vec3<f32> {
    let h = normalize(v + l);
    let nl = max(dot(n, l), 0.0);
    let nv = max(dot(n, v), 1e-4);
    let nh = max(dot(n, h), 0.0);
    let a = max(rough * rough, 0.002);
    let a2 = a * a;
    let dd = nh * nh * (a2 - 1.0) + 1.0;
    let dist = a2 / (3.1415927 * dd * dd);
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    let vis = 1.0 / ((nv * (1.0 - k) + k) * (nl * (1.0 - k) + k));
    let f = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - max(dot(h, v), 0.0), 5.0);
    return f * (dist * vis * 0.25 * nl * 3.1415927);
}

@fragment
fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    // Samples and derivatives first (they need uniform control flow).
    let texel = textureSample(tex, smp, i.uv);
    let nmap = textureSample(ntex, nsmp, i.uv).xyz;
    let mr = textureSample(mrtex, nsmp, i.uv);
    let ao_t = textureSample(aotex, nsmp, i.uv).x;
    let em_t = textureSample(emtex, nsmp, i.uv).xyz;
    let dp1 = dpdx(i.world);
    let dp2 = dpdy(i.world);
    let duv1 = dpdx(i.uv);
    let duv2 = dpdy(i.uv);
    let face = normalize(cross(dp1, dp2));
    let sun = sun_visible(i.world, face, i.clip.xy);
    if (d.tint.w < 255.0) {
        if (bayer(u32(i.clip.x), u32(i.clip.y)) >= d.tint.w) {
            discard;
        }
    }
    var albedo = i.color;
    if (d.flags.x > 0.5) {
        if (texel.w < 0.5) {
            discard;
        }
        albedo = albedo * texel.xyz;
    }
    albedo = lin(albedo);
    var emission = lin(d.emission.xyz);
    if (d.pbr.z > 0.5) {
        emission = emission * lin(em_t);
    }
    // Ambient occlusion from the texture (1: none).
    let ao = mix(1.0, ao_t, d.pbr.y);
    var col: vec3<f32>;
    let mode = d.params.w;
    if (mode > 2.5) {
        // Lightmap (LightmapGI): the baked lit color. Sun shadows of moving
        // things take away the sun's share of it (alpha); where the bake
        // already had a shadow the share is all, so nothing changes.
        let lm = lin(texel.xyz) * 2.0;
        let share = clamp(texel.w * 2.0 - 1.0, 0.0, 1.0);
        col = lm * (share + (1.0 - share) * sun) + emission;
    } else if (mode > 1.5) {
        col = albedo + emission;
    } else {
        let v = normalize(g.eye.xyz - i.world);
        var n = normalize(i.normal);
        if (mode < 0.5) {
            n = face;
        }
        if (dot(n, v) < 0.0) {
            n = -n;
        }
        // Normal map, glTF's convention (green up in the image): the mesh's
        // tangents, or a frame from the screen-space derivatives.
        if (d.flags.y > 0.5) {
            let m = vec3<f32>((nmap.x * 2.0 - 1.0) * d.pbr.w, (nmap.y * 2.0 - 1.0) * d.pbr.w, nmap.z * 2.0 - 1.0);
            if (dot(i.tangent.xyz, i.tangent.xyz) > 1e-6) {
                let t = normalize(i.tangent.xyz - n * dot(n, i.tangent.xyz));
                let b = cross(n, t) * select(-1.0, 1.0, i.tangent.w >= 0.0);
                n = normalize(t * m.x + b * m.y + n * m.z);
            } else {
                let p2 = cross(dp2, n);
                let p1 = cross(n, dp1);
                let t = p2 * duv1.x + p1 * duv2.x;
                let b = p2 * duv1.y + p1 * duv2.y;
                let inv = inverseSqrt(max(max(dot(t, t), dot(b, b)), 1e-20));
                n = normalize(t * inv * m.x - b * inv * m.y + n * m.z);
            }
        }
        let l = g.light_dir.xyz;
        let light = lin(g.light_color.xyz);
        var metal = clamp(d.params.x, 0.0, 1.0);
        var rough = clamp(d.emission.w, 0.0, 1.0);
        if (d.pbr.x > 0.5) {
            rough = rough * mr.y;
            metal = metal * mr.z;
        }
        if (filmic()) {
            let f0 = mix(vec3<f32>(0.04), albedo, metal);
            let spec = ggx(n, v, l, rough, f0);
            var diffuse = albedo * (1.0 - metal) * max(dot(n, l), 0.0);
            if (d.amb_down.w > 0.5) {
                // Double-sided (leaves, grass): some sun shines through.
                diffuse = diffuse + albedo * 0.3 * max(-dot(n, l), 0.0);
            }
            let direct = (diffuse + spec) * light;
            // Ambient: diffuse, and the sky's reflection for smooth and metal
            // surfaces (prefiltered: rougher = blurrier).
            let amb = ambient_here(n) * ao;
            let r = reflect(-v, n);
            let nv = max(dot(n, v), 1e-4);
            var env: vec3<f32>;
            if (g.local_count.y > 0.5) {
                let pre = textureSampleLevel(env_cube, env_smp, r, rough * 5.0).xyz;
                // Light probes / a dark room dim the sky's reflection too.
                let dim = select(1.0, clamp(dot(ambient_here(r), vec3<f32>(0.333)) / max(dot(ambient_for(r), vec3<f32>(0.333)), 1e-4), 0.0, 1.0), d.amb_up.w > 0.5);
                env = pre * env_brdf(f0, rough, nv) * ao * dim;
            } else {
                let fr = f0 + (max(vec3<f32>(1.0 - rough), f0) - f0) * pow(1.0 - nv, 5.0);
                // (The ambient colors are the sky's scaled down by 0.4: undo
                // that for reflections, which see the sky itself.)
                env = ambient_for(r) * 2.5 * fr * (1.0 - rough * 0.7) * ao;
            }
            col = albedo * (1.0 - metal) * (amb + local_diffuse(i.world, n)) + env + direct * sun + emission;
        } else {
            let diffuse_k = 1.0 - 0.7 * metal;
            let smoothness = 1.0 - rough;
            let spec_k = smoothness * smoothness;
            var spec = vec3<f32>(0.0);
            if (spec_k > 0.001) {
                let h = normalize(l + v);
                let s = pow(max(dot(n, h), 0.0), 4.0 + spec_k * 124.0) * spec_k;
                spec = light * mix(vec3<f32>(1.0), albedo, metal) * s;
            }
            let direct = albedo * light * (max(dot(n, l), 0.0) * diffuse_k) + spec;
            col = albedo * (ambient_here(n) * ao + local_diffuse(i.world, n) * diffuse_k) + direct * sun + emission;
        }
    }
    if (g.vis_on.x > 0.5) {
        let dx = i.world.x - g.vis0.x;
        let dz = i.world.z - g.vis0.y;
        let d2 = dx * dx + dz * dz;
        let seen = d2 <= g.vis1.z * g.vis1.z || (d2 <= g.vis1.y * g.vis1.y && dx * g.vis0.z + dz * g.vis0.w >= g.vis1.x * sqrt(d2));
        if (!seen) {
            col = col * g.vis1.w;
        }
    }
    col = apply_fog(col, i.world);
    if (g.fog_color.w > 0.5) {
        let f = clamp((i.depth - g.fog.x) * g.fog.y, 0.0, 1.0);
        col = mix(col, lin(g.fog_color.xyz), f);
    }
    if (filmic()) {
        return vec4<f32>(max(col, vec3<f32>(0.0)), 1.0);
    }
    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// ---------------------------------------------------------------- decals
// A Decal projects its texture onto what is in its box (Draw: model = the
// box, -0.5..0.5; normal_m = clip space → box space). The pixel's world
// point comes from the depth buffer; it is lit like the surface it is on.

@group(3) @binding(2) var depth_tex: texture_depth_2d;

const BOX_CORNERS = array<vec3<f32>, 8>(
    vec3<f32>(-0.5, -0.5, -0.5), vec3<f32>(0.5, -0.5, -0.5), vec3<f32>(0.5, 0.5, -0.5), vec3<f32>(-0.5, 0.5, -0.5),
    vec3<f32>(-0.5, -0.5, 0.5), vec3<f32>(0.5, -0.5, 0.5), vec3<f32>(0.5, 0.5, 0.5), vec3<f32>(-0.5, 0.5, 0.5),
);
// Counter-clockwise from outside.
const BOX_TRIS = array<u32, 36>(
    4u, 5u, 6u, 4u, 6u, 7u,  1u, 0u, 3u, 1u, 3u, 2u,
    5u, 1u, 2u, 5u, 2u, 6u,  0u, 4u, 7u, 0u, 7u, 3u,
    7u, 6u, 2u, 7u, 2u, 3u,  0u, 1u, 5u, 0u, 5u, 4u,
);

@vertex
fn vs_decal(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return g.view_proj * (d.model * vec4<f32>(BOX_CORNERS[BOX_TRIS[i]], 1.0));
}

@fragment
fn fs_decal(@builtin(position) fc: vec4<f32>) -> @location(0) vec4<f32> {
    let z = textureLoad(depth_tex, vec2<i32>(fc.xy), 0);
    let ndc = vec4<f32>(fc.x / g.fog.z * 2.0 - 1.0, 1.0 - fc.y / g.fog.w * 2.0, z, 1.0);
    let q = d.normal_m * ndc;
    let local = q.xyz / q.w;
    let world = (d.model * vec4<f32>(local, 1.0)).xyz;
    // The surface's facing, from the neighbors' points (before any discard).
    let face = normalize(cross(dpdx(world), dpdy(world)));
    let uv = vec2<f32>(local.x + 0.5, 0.5 - local.y) * d.params.yz + d.flags.zw;
    let texel = textureSampleLevel(tex, smp, uv, 0.0);
    if (any(abs(local) > vec3<f32>(0.5)) || z >= 1.0) {
        discard;
    }
    var n = face;
    if (dot(n, g.eye.xyz - world) < 0.0) {
        n = -n;
    }
    // Fades on surfaces that turn away from the decal's direction.
    let axis = normalize(d.model[2].xyz);
    let fade = smoothstep(0.25, 0.55, abs(dot(n, axis)));
    var albedo = d.tint.xyz;
    var a = d.tint.w / 255.0 * fade;
    if (d.flags.x > 0.5) {
        albedo = albedo * texel.xyz;
        a = a * texel.w;
    }
    if (a <= 0.003) {
        discard;
    }
    albedo = lin(albedo);
    let l = g.light_dir.xyz;
    let sun = sun_visible(world, n, fc.xy);
    var col = albedo * (ambient_for(n) + local_diffuse(world, n) + lin(g.light_color.xyz) * (max(dot(n, l), 0.0) * sun)) + lin(d.emission.xyz);
    col = apply_fog(col, world);
    if (g.fog_color.w > 0.5) {
        let f = clamp((length(world - g.eye.xyz) - g.fog.x) * g.fog.y, 0.0, 1.0);
        col = mix(col, lin(g.fog_color.xyz), f);
    }
    if (!filmic()) {
        col = clamp(col, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(max(col, vec3<f32>(0.0)), a);
}

// ---------------------------------------------------------------- sky
// A full-screen triangle at the far plane: drawn last, only where the
// depth is still clear.

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: SkyOut;
    o.clip = vec4<f32>(p[i], 1.0, 1.0);
    return o;
}

@fragment
fn fs_sky(o: SkyOut) -> @location(0) vec4<f32> {
    let nx = o.clip.x / g.fog.z * 2.0 - 1.0;
    let ny = 1.0 - o.clip.y / g.fog.w * 2.0;
    let dir = normalize(g.sky_fwd.xyz + g.sky_right.xyz * nx + g.sky_up.xyz * ny);
    let u = atan2(dir.x, -dir.z) / 6.2831853 + 0.5;
    let v = acos(clamp(dir.y, -1.0, 1.0)) / 3.1415927;
    let pano = textureSampleLevel(tex, smp, vec2<f32>(u, v), 0.0).xyz;
    var base: vec3<f32>;
    if (g.sky_fwd.w > 1.5) {
        base = pano;
    } else if (dir.y >= 0.0) {
        base = mix(g.sky_horizon.xyz, g.sky_top.xyz, sqrt(dir.y));
    } else {
        base = mix(g.sky_horizon.xyz, g.sky_ground.xyz, min(-dir.y * 6.0, 1.0));
    }
    var c = lin(base) * g.sky_right.w;
    // The sun's disk: far brighter than the sky in the filmic look (it glows).
    let sun_c = lin(g.sun_color.xyz) * select(1.0, 12.0, filmic());
    if (g.sky_up.w < 1.0) {
        let k = dot(dir, g.light_dir.xyz);
        if (k > g.sky_up.w) {
            c = sun_c;
        } else {
            let glow = clamp((k - g.sky_up.w + 0.03) / 0.03, 0.0, 1.0);
            c = c + lin(g.sun_color.xyz) * (glow * glow * 0.5);
        }
    }
    // Height fog hides the horizon (and dims the sun behind it).
    if (g.hfog0.w > 0.0) {
        c = mix(c, fog_color(dir), fog_amount(g.eye.xyz + dir * g.hfog2.y));
    }
    if (filmic()) {
        return vec4<f32>(max(c, vec3<f32>(0.0)), 1.0);
    }
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// ---------------------------------------------------------------- volumetric fog
// Light shafts: drawn at 1/VOL_SCALE of the size. Each pixel walks from the
// eye to what is drawn there (at most 150 m), adding the sun's light that
// the fog scatters toward the eye where the sun's shadow map says the sun
// reaches; then it is added onto the frame.

const VOL_SCALE: f32 = 4.0;
const VOL_STEPS: i32 = 24;

@fragment
fn fs_volume(o: SkyOut) -> @location(0) vec4<f32> {
    let full = o.clip.xy * VOL_SCALE;
    let size = vec2<f32>(textureDimensions(depth_tex));
    let at = vec2<i32>(clamp(full, vec2<f32>(0.0), size - 1.0));
    let z = textureLoad(depth_tex, at, 0);
    let ndc = vec4<f32>(full.x / g.fog.z * 2.0 - 1.0, 1.0 - full.y / g.fog.w * 2.0, z, 1.0);
    let wp = g.inv_view_proj * ndc;
    let p = wp.xyz / wp.w;
    let eye = g.eye.xyz;
    let ray = p - eye;
    let dist = min(length(ray), 150.0);
    let dir = normalize(ray);
    let dt = dist / f32(VOL_STEPS);
    let jitter = fract(sin(dot(o.clip.xy, vec2<f32>(12.9898, 78.233))) * 43758.547);
    var trans = 1.0;
    var acc = 0.0;
    for (var k = 0; k < VOL_STEPS; k++) {
        let t = (f32(k) + jitter) * dt;
        if (t < g.hfog1.z) {
            continue;
        }
        let q = eye + dir * t;
        let dens = g.hfog0.w * exp(clamp(-g.hfog1.y * (q.y - g.hfog1.x), -40.0, 40.0));
        var vis = 1.0;
        if (g.light_dir.w > 0.5) {
            let lp = g.light_vp * vec4<f32>(q, 1.0);
            let uv = vec2<f32>(lp.x * 0.5 + 0.5, 0.5 - lp.y * 0.5);
            if (uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && lp.z <= 1.0) {
                vis = textureSampleCompareLevel(shadow_map, shadow_smp, uv, lp.z - g.light_color.w);
            }
        }
        acc = acc + dens * vis * trans * dt;
        trans = trans * exp(-dens * dt);
    }
    // More light scattered forward, toward the sun.
    let c = max(dot(dir, g.light_dir.xyz), 0.0);
    let phase = 0.15 + 0.85 * pow(c, 6.0);
    let light = lin(g.light_color.xyz) * (acc * phase * g.hfog2.x);
    return vec4<f32>(light, 1.0);
}

// The light shafts added onto the frame (blended: one + one).
@fragment
fn fs_volume_add(o: SkyOut) -> @location(0) vec4<f32> {
    let uv = o.clip.xy / (VOL_SCALE * vec2<f32>(textureDimensions(tex)));
    return vec4<f32>(textureSampleLevel(tex, smp, uv, 0.0).xyz, 1.0);
}
