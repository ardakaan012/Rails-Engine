// Rail GPU backend: the sun's shadow map (depth only, both sides).

struct ShadowGlobals {
    light_vp: mat4x4<f32>,
};

struct Draw {
    model: mat4x4<f32>,
    normal_m: mat4x4<f32>,
    tint: vec4<f32>,
    emission: vec4<f32>,
    params: vec4<f32>,
    flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> sg: ShadowGlobals;
@group(1) @binding(0) var<uniform> d: Draw;

@vertex
fn vs_shadow(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {
    let p = sg.light_vp * (d.model * vec4<f32>(pos, 1.0));
    // Casters between the light and the map's near side still cast.
    return vec4<f32>(p.xy, clamp(p.z, 0.0, 1.0), 1.0);
}
