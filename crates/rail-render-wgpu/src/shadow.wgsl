// Rail GPU backend: the sun's shadow map (depth only, both sides).

struct ShadowGlobals {
    light_vp: mat4x4<f32>,
    // Wind: direction x, z, strength, phase (as shader.wgsl's Globals).
    wind: vec4<f32>,
};

struct Draw {
    model: mat4x4<f32>,
    normal_m: mat4x4<f32>,
    tint: vec4<f32>,
    emission: vec4<f32>,
    params: vec4<f32>,
    flags: vec4<f32>,
    amb_up: vec4<f32>,
    amb_side: vec4<f32>,
    amb_down: vec4<f32>,
    pbr: vec4<f32>,
};

@group(0) @binding(0) var<uniform> sg: ShadowGlobals;
@group(1) @binding(0) var<uniform> d: Draw;
@group(2) @binding(0) var tex: texture_2d<f32>;
@group(2) @binding(1) var smp: sampler;

// As shader.wgsl's sway (keep the two the same).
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

fn world(pos: vec3<f32>, m: mat4x4<f32>) -> vec4<f32> {
    let w = m * vec4<f32>(pos, 1.0);
    return vec4<f32>(w.xyz + sway(m[3].xyz, (w.y - m[3].y) * d.amb_side.w, sg.wind), 1.0);
}

// The copy's model matrix comes per instance (see shader.wgsl).
@vertex
fn vs_shadow(@location(0) pos: vec3<f32>, @location(4) m0: vec4<f32>, @location(5) m1: vec4<f32>, @location(6) m2: vec4<f32>, @location(7) m3: vec4<f32>) -> @builtin(position) vec4<f32> {
    let p = sg.light_vp * world(pos, mat4x4<f32>(m0, m1, m2, m3));
    // Casters between the light and the map's near side still cast.
    return vec4<f32>(p.xy, clamp(p.z, 0.0, 1.0), 1.0);
}

// A spot light's map: a perspective view from the light.
@vertex
fn vs_spot_shadow(@location(0) pos: vec3<f32>, @location(4) m0: vec4<f32>, @location(5) m1: vec4<f32>, @location(6) m2: vec4<f32>, @location(7) m3: vec4<f32>) -> @builtin(position) vec4<f32> {
    return sg.light_vp * world(pos, mat4x4<f32>(m0, m1, m2, m3));
}

// Cut-out casters (double-sided with a color texture: leaves, grass,
// fences): their see-through texels cast no shadow.
struct CutOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_shadow_cut(@location(0) pos: vec3<f32>, @location(3) uv: vec2<f32>, @location(4) m0: vec4<f32>, @location(5) m1: vec4<f32>, @location(6) m2: vec4<f32>, @location(7) m3: vec4<f32>) -> CutOut {
    var o: CutOut;
    let p = sg.light_vp * world(pos, mat4x4<f32>(m0, m1, m2, m3));
    o.clip = vec4<f32>(p.xy, clamp(p.z, 0.0, 1.0), 1.0);
    o.uv = uv * d.params.yz + d.flags.zw;
    return o;
}

@vertex
fn vs_spot_shadow_cut(@location(0) pos: vec3<f32>, @location(3) uv: vec2<f32>, @location(4) m0: vec4<f32>, @location(5) m1: vec4<f32>, @location(6) m2: vec4<f32>, @location(7) m3: vec4<f32>) -> CutOut {
    var o: CutOut;
    o.clip = sg.light_vp * world(pos, mat4x4<f32>(m0, m1, m2, m3));
    o.uv = uv * d.params.yz + d.flags.zw;
    return o;
}

@fragment
fn fs_shadow_cut(i: CutOut) {
    if (textureSample(tex, smp, i.uv).w < 0.5) {
        discard;
    }
}
