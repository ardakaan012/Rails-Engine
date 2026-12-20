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
    // x: textured, y: normal map.
    flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_smp: sampler_comparison;
@group(1) @binding(0) var<uniform> d: Draw;
@group(2) @binding(0) var tex: texture_2d<f32>;
@group(2) @binding(1) var smp: sampler;
@group(3) @binding(0) var ntex: texture_2d<f32>;
@group(3) @binding(1) var nsmp: sampler;

struct VIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
};

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) depth: f32,
};

@vertex
fn vs_main(v: VIn) -> VOut {
    var o: VOut;
    let w = d.model * vec4<f32>(v.pos, 1.0);
    o.world = w.xyz;
    o.clip = g.view_proj * w;
    o.normal = (d.normal_m * vec4<f32>(v.normal, 0.0)).xyz;
    o.color = v.color * d.tint.xyz;
    o.uv = v.uv * d.params.yz;
    o.depth = o.clip.w;
    return o;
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
    let emission = lin(d.emission.xyz);
    var col: vec3<f32>;
    let mode = d.params.w;
    if (mode > 1.5) {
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
        // Normal map: a frame from the screen-space derivatives (no tangents
        // needed); glTF's convention (green up).
        if (d.flags.y > 0.5) {
            let m = vec3<f32>(nmap.x * 2.0 - 1.0, -(nmap.y * 2.0 - 1.0), nmap.z * 2.0 - 1.0);
            let p2 = cross(dp2, n);
            let p1 = cross(n, dp1);
            let t = p2 * duv1.x + p1 * duv2.x;
            let b = p2 * duv1.y + p1 * duv2.y;
            let inv = inverseSqrt(max(max(dot(t, t), dot(b, b)), 1e-20));
            n = normalize(t * inv * m.x + b * inv * m.y + n * m.z);
        }
        let l = g.light_dir.xyz;
        let light = lin(g.light_color.xyz);
        let metal = clamp(d.params.x, 0.0, 1.0);
        let rough = clamp(d.emission.w, 0.0, 1.0);
        if (filmic()) {
            let f0 = mix(vec3<f32>(0.04), albedo, metal);
            let spec = ggx(n, v, l, rough, f0);
            let diffuse = albedo * (1.0 - metal) * max(dot(n, l), 0.0);
            let direct = (diffuse + spec) * light;
            // Ambient: diffuse, and the sky's reflection for smooth and metal surfaces.
            let amb = ambient_for(n);
            let r = reflect(-v, n);
            let fr = f0 + (max(vec3<f32>(1.0 - rough), f0) - f0) * pow(1.0 - max(dot(n, v), 0.0), 5.0);
            // (The ambient colors are the sky's scaled down by 0.4: undo
            // that for reflections, which see the sky itself.)
            let env = ambient_for(r) * 2.5 * fr * (1.0 - rough * 0.7);
            col = albedo * (1.0 - metal) * amb + env + direct * sun + emission;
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
            col = albedo * ambient_for(n) + direct * sun + emission;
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
    if (g.fog_color.w > 0.5) {
        let f = clamp((i.depth - g.fog.x) * g.fog.y, 0.0, 1.0);
        col = mix(col, lin(g.fog_color.xyz), f);
    }
    if (filmic()) {
        return vec4<f32>(max(col, vec3<f32>(0.0)), 1.0);
    }
    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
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
    if (filmic()) {
        return vec4<f32>(max(c, vec3<f32>(0.0)), 1.0);
    }
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
