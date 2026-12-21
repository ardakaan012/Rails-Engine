// Rail GPU backend, after the scene: ambient occlusion from the depth
// buffer, bloom (a chain of smaller and smaller images, added back up),
// and the final picture: AO and bloom applied, exposure, ACES tone mapping,
// sRGB; then FXAA. All passes draw one full-screen triangle and work in
// pixels of their target (the frame uses the top-left part of each image).

struct Post {
    // Inverse projection (view-space positions from depth).
    inv_proj: mat4x4<f32>,
    proj: mat4x4<f32>,
    // Frame size in pixels (w, h), 1 / (w, h).
    size: vec4<f32>,
    // filmic (0/1), exposure × gain, AO strength, AO radius (m).
    look: vec4<f32>,
    // bloom strength, bloom threshold, FXAA (0/1), -.
    look2: vec4<f32>,
    // Color grading: saturation, contrast, vignette, grain; shadows tint
    // (× color) + table strength; midtones tint + frame; highlights tint +
    // on (0/1).
    grade0: vec4<f32>,
    grade1: vec4<f32>,
    grade2: vec4<f32>,
    grade3: vec4<f32>,
};

// One bloom pass: the source's texel size and the part of it in use
// (uv max), the target's texel size.
struct Pass {
    // source texel size (1/w, 1/h), source uv max (x, y).
    src: vec4<f32>,
    // target texel size (1/w, 1/h), -, -.
    dst: vec4<f32>,
    // threshold, soft knee, first pass (0/1), -.
    p: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Post;
@group(0) @binding(1) var lin_smp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> VOut {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: VOut;
    o.pos = vec4<f32>(p[i], 0.0, 1.0);
    return o;
}

//--- ssao
@group(1) @binding(0) var depth_tex: texture_depth_2d;

fn view_pos(px: vec2<i32>) -> vec3<f32> {
    let q = clamp(px, vec2<i32>(0), vec2<i32>(u.size.xy) - vec2<i32>(1));
    let z = textureLoad(depth_tex, q, 0);
    let ndc = vec4<f32>((vec2<f32>(q) + 0.5) * u.size.zw * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), z, 1.0);
    let v = u.inv_proj * ndc;
    return v.xyz / v.w;
}

const KERNEL = array<vec3<f32>, 12>(
    vec3<f32>(0.53, 0.07, 0.38), vec3<f32>(-0.42, 0.33, 0.21), vec3<f32>(0.11, -0.52, 0.47), vec3<f32>(-0.25, -0.18, 0.71),
    vec3<f32>(0.71, -0.35, 0.29), vec3<f32>(-0.68, -0.44, 0.33), vec3<f32>(0.24, 0.72, 0.42), vec3<f32>(-0.09, 0.47, 0.84),
    vec3<f32>(0.37, 0.21, 0.13), vec3<f32>(-0.31, 0.06, 0.17), vec3<f32>(0.05, -0.27, 0.12), vec3<f32>(0.14, 0.12, 0.24),
);

@fragment
fn fs_ssao(o: VOut) -> @location(0) vec4<f32> {
    let px = vec2<i32>(o.pos.xy);
    let z = textureLoad(depth_tex, px, 0);
    if (z >= 1.0) {
        return vec4<f32>(1.0);
    }
    let p = view_pos(px);
    // The surface's normal from its neighbours (the closer side, so edges hold).
    let r = view_pos(px + vec2<i32>(1, 0)) - p;
    let l = p - view_pos(px - vec2<i32>(1, 0));
    let dn = view_pos(px + vec2<i32>(0, 1)) - p;
    let up = p - view_pos(px - vec2<i32>(0, 1));
    let dx = select(l, r, abs(r.z) < abs(l.z));
    let dy = select(up, dn, abs(dn.z) < abs(up.z));
    var n = normalize(cross(dy, dx));
    if (dot(n, -p) < 0.0) {
        n = -n;
    }
    // A frame around n, turned per pixel (4×4 pattern; the blur hides it).
    let a = f32((px.x & 3) * 4 + (px.y & 3)) * 0.3926991;
    let rnd = vec3<f32>(cos(a), sin(a), 0.0);
    let t = normalize(rnd - n * dot(rnd, n));
    let b = cross(n, t);
    let radius = u.look.w;
    var occ = 0.0;
    for (var k = 0; k < 12; k++) {
        let s = p + (t * KERNEL[k].x + b * KERNEL[k].y + n * KERNEL[k].z) * radius;
        let c = u.proj * vec4<f32>(s, 1.0);
        let uv = c.xy / c.w * vec2<f32>(0.5, -0.5) + 0.5;
        let spx = vec2<i32>(uv * u.size.xy);
        if (any(spx < vec2<i32>(0)) || any(spx >= vec2<i32>(u.size.xy))) {
            continue;
        }
        let scene_z = view_pos(spx).z;
        // Closer geometry covers the sample (view space looks along -z).
        let range = smoothstep(0.0, 1.0, radius / max(abs(p.z - scene_z), 1e-4));
        occ += select(0.0, 1.0, scene_z >= s.z + 0.02) * range;
    }
    let ao = 1.0 - occ / 12.0;
    return vec4<f32>(ao, ao, ao, 1.0);
}

//--- ao_blur
@group(1) @binding(0) var ao_tex: texture_2d<f32>;

// 4×4 box blur (matches the 4×4 turning pattern).
@fragment
fn fs_ao_blur(o: VOut) -> @location(0) vec4<f32> {
    let px = vec2<i32>(o.pos.xy);
    let m = vec2<i32>(u.size.xy) - vec2<i32>(1);
    var s = 0.0;
    for (var y = -2; y < 2; y++) {
        for (var x = -2; x < 2; x++) {
            s += textureLoad(ao_tex, clamp(px + vec2<i32>(x, y), vec2<i32>(0), m), 0).x;
        }
    }
    let ao = s / 16.0;
    return vec4<f32>(ao, ao, ao, 1.0);
}

//--- bloom
@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var<uniform> pass_u: Pass;

fn src_at(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src_tex, lin_smp, min(uv, pass_u.src.zw), 0.0).xyz;
}

// Downsample: a 13-tap filter (smooth, no flicker).
@fragment
fn fs_down(o: VOut) -> @location(0) vec4<f32> {
    let uv = o.pos.xy * pass_u.dst.xy;
    let t = pass_u.src.xy;
    let c = src_at(uv);
    let a = src_at(uv + t * vec2<f32>(-2.0, -2.0)) + src_at(uv + t * vec2<f32>(2.0, -2.0)) + src_at(uv + t * vec2<f32>(-2.0, 2.0)) + src_at(uv + t * vec2<f32>(2.0, 2.0));
    let bb = src_at(uv + t * vec2<f32>(-1.0, -1.0)) + src_at(uv + t * vec2<f32>(1.0, -1.0)) + src_at(uv + t * vec2<f32>(-1.0, 1.0)) + src_at(uv + t * vec2<f32>(1.0, 1.0));
    let e = src_at(uv + t * vec2<f32>(-2.0, 0.0)) + src_at(uv + t * vec2<f32>(2.0, 0.0)) + src_at(uv + t * vec2<f32>(0.0, -2.0)) + src_at(uv + t * vec2<f32>(0.0, 2.0));
    var col = c * 0.125 + a * 0.03125 + bb * 0.125 + e * 0.0625;
    if (pass_u.p.z > 0.5) {
        // First pass: keep only what is brighter than the threshold (soft knee).
        let br = max(col.x, max(col.y, col.z));
        let th = pass_u.p.x;
        let knee = max(th * pass_u.p.y, 1e-4);
        let soft = clamp(br - th + knee, 0.0, 2.0 * knee);
        let w = max(soft * soft / (4.0 * knee), br - th) / max(br, 1e-4);
        col = col * w;
    }
    return vec4<f32>(col, 1.0);
}

// Upsample: a 3×3 tent, added onto the bigger image (blending: one, one).
@fragment
fn fs_up(o: VOut) -> @location(0) vec4<f32> {
    let uv = o.pos.xy * pass_u.dst.xy;
    let t = pass_u.src.xy;
    var c = src_at(uv) * 4.0;
    c += (src_at(uv + vec2<f32>(-t.x, 0.0)) + src_at(uv + vec2<f32>(t.x, 0.0)) + src_at(uv + vec2<f32>(0.0, -t.y)) + src_at(uv + vec2<f32>(0.0, t.y))) * 2.0;
    c += src_at(uv + vec2<f32>(-t.x, -t.y)) + src_at(uv + vec2<f32>(t.x, -t.y)) + src_at(uv + vec2<f32>(-t.x, t.y)) + src_at(uv + vec2<f32>(t.x, t.y));
    return vec4<f32>(c / 16.0, 1.0);
}

//--- composite
@group(1) @binding(0) var hdr_tex: texture_2d<f32>;
@group(1) @binding(1) var ao_final: texture_2d<f32>;
@group(1) @binding(2) var bloom_tex: texture_2d<f32>;
// The color table: N slices of N×N side by side (blue across slices, red
// across a slice, green down).
@group(1) @binding(3) var lut_tex: texture_2d<f32>;

fn lut_sample(c: vec3<f32>) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(lut_tex));
    let n = dims.y;
    let b = clamp(c.b, 0.0, 1.0) * (n - 1.0);
    let b0 = floor(b);
    let b1 = min(b0 + 1.0, n - 1.0);
    let x = clamp(c.r, 0.0, 1.0) * (n - 1.0) + 0.5;
    let y = (clamp(c.g, 0.0, 1.0) * (n - 1.0) + 0.5) / n;
    let a = textureSampleLevel(lut_tex, lin_smp, vec2<f32>((b0 * n + x) / dims.x, y), 0.0).xyz;
    let d = textureSampleLevel(lut_tex, lin_smp, vec2<f32>((b1 * n + x) / dims.x, y), 0.0).xyz;
    return mix(a, d, b - b0);
}

// As rail_render::ColorGrade::apply (+ the table, vignette and grain).
fn grade(c0: vec3<f32>, px: vec2<f32>) -> vec3<f32> {
    var c = c0;
    if (u.grade1.w > 0.0) {
        c = mix(c, lut_sample(c), u.grade1.w);
    }
    c = (c - 0.5) * u.grade0.y + 0.5;
    let l0 = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    c = mix(vec3<f32>(l0), c, u.grade0.x);
    let l = clamp(l0, 0.0, 1.0);
    let ws = (1.0 - l) * (1.0 - l);
    let wh = l * l;
    let wm = max(1.0 - ws - wh, 0.0);
    c = c * (u.grade1.xyz * ws + u.grade2.xyz * wm + u.grade3.xyz * wh);
    if (u.grade0.z > 0.0) {
        let aspect = u.size.x / u.size.y;
        let d = vec2<f32>((px.x * u.size.z - 0.5) * aspect, px.y * u.size.w - 0.5);
        let r = length(d) / sqrt(0.25 * aspect * aspect + 0.25);
        let t = clamp((r - 0.35) / 0.65, 0.0, 1.0);
        c = c * (1.0 - u.grade0.z * t * t * (3.0 - 2.0 * t));
    }
    if (u.grade0.w > 0.0) {
        let n = fract(sin(dot(px + vec2<f32>(u.grade2.w * 7.13, u.grade2.w * 3.71), vec2<f32>(12.9898, 78.233))) * 43758.547);
        c = c + (n - 0.5) * u.grade0.w * 0.2;
    }
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn aces(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

@fragment
fn fs_composite(o: VOut) -> @location(0) vec4<f32> {
    let px = vec2<i32>(o.pos.xy);
    var c = textureLoad(hdr_tex, px, 0).xyz;
    if (u.look.z > 0.0) {
        let ao = textureLoad(ao_final, px, 0).x;
        c = c * max(mix(1.0, ao, u.look.z), 0.0);
    }
    if (u.look2.x > 0.0) {
        let uv = o.pos.xy / vec2<f32>(textureDimensions(hdr_tex));
        c = c + textureSampleLevel(bloom_tex, lin_smp, uv, 0.0).xyz * u.look2.x;
    }
    if (u.look.x > 0.5) {
        c = to_srgb(aces(c * u.look.y));
    }
    var out = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    if (u.grade3.w > 0.5) {
        out = grade(out, o.pos.xy);
    }
    // Luma in alpha, for FXAA.
    return vec4<f32>(out, dot(out, vec3<f32>(0.299, 0.587, 0.114)));
}

//--- fxaa
@group(1) @binding(0) var ldr_tex: texture_2d<f32>;

fn luma_at(uv: vec2<f32>) -> f32 {
    return textureSampleLevel(ldr_tex, lin_smp, uv, 0.0).w;
}

// FXAA (a compact version of Timothy Lottes' FXAA 3.11 "quality" idea):
// find edges by luma contrast, blend along them.
@fragment
fn fs_fxaa(o: VOut) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(ldr_tex));
    let inv = 1.0 / full;
    let uv = o.pos.xy * inv;
    let umax = (u.size.xy - 0.5) * inv;
    let m = textureSampleLevel(ldr_tex, lin_smp, uv, 0.0);
    let lm = m.w;
    let ln = luma_at(min(uv + vec2<f32>(0.0, -inv.y), umax));
    let ls = luma_at(min(uv + vec2<f32>(0.0, inv.y), umax));
    let le = luma_at(min(uv + vec2<f32>(inv.x, 0.0), umax));
    let lw = luma_at(min(uv + vec2<f32>(-inv.x, 0.0), umax));
    let lo = min(lm, min(min(ln, ls), min(le, lw)));
    let hi = max(lm, max(max(ln, ls), max(le, lw)));
    let range = hi - lo;
    if (range < max(0.0312, hi * 0.125)) {
        return vec4<f32>(m.xyz, 1.0);
    }
    let lnw = luma_at(min(uv + vec2<f32>(-inv.x, -inv.y), umax));
    let lne = luma_at(min(uv + vec2<f32>(inv.x, -inv.y), umax));
    let lsw = luma_at(min(uv + vec2<f32>(-inv.x, inv.y), umax));
    let lse = luma_at(min(uv + vec2<f32>(inv.x, inv.y), umax));
    var dir = vec2<f32>(-((lnw + lne) - (lsw + lse)), (lnw + lsw) - (lne + lse));
    let reduce = max((ln + ls + le + lw) * 0.03125, 1.0 / 128.0);
    let k = 1.0 / (min(abs(dir.x), abs(dir.y)) + reduce);
    dir = clamp(dir * k, vec2<f32>(-8.0), vec2<f32>(8.0)) * inv;
    let a = 0.5 * (textureSampleLevel(ldr_tex, lin_smp, min(uv + dir * (1.0 / 3.0 - 0.5), umax), 0.0).xyz + textureSampleLevel(ldr_tex, lin_smp, min(uv + dir * (2.0 / 3.0 - 0.5), umax), 0.0).xyz);
    let b = a * 0.5 + 0.25 * (textureSampleLevel(ldr_tex, lin_smp, min(uv - dir * 0.5, umax), 0.0).xyz + textureSampleLevel(ldr_tex, lin_smp, min(uv + dir * 0.5, umax), 0.0).xyz);
    let lb = dot(b, vec3<f32>(0.299, 0.587, 0.114));
    if (lb < lo || lb > hi) {
        return vec4<f32>(a, 1.0);
    }
    return vec4<f32>(b, 1.0);
}
