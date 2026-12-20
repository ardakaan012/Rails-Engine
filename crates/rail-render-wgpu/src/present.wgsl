// Shows a frame in the window: the 3D image, with the CPU's 2D / UI layer
// over it. The layer's colors are already multiplied by their opacity and
// its alpha is the transparency (rail_render::LAYER_CLEAR): image * a + layer.

struct Present {
    // How much of the (largest-size) 3D image the frame uses.
    image_uv: vec2<f32>,
    // 1: draw the layer, 0: nothing is on it.
    layer_on: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: Present;
@group(0) @binding(1) var image: texture_2d<f32>;
@group(0) @binding(2) var layer: texture_2d<f32>;
@group(0) @binding(3) var pick: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// One triangle over the whole viewport (the aspect-fit rectangle).
@vertex
fn vs_present(@builtin(vertex_index) i: u32) -> VOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var o: VOut;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}

@fragment
fn fs_present(v: VOut) -> @location(0) vec4<f32> {
    let img = textureSample(image, pick, v.uv * u.image_uv).rgb;
    let l = textureSample(layer, pick, v.uv);
    if (u.layer_on < 0.5) {
        return vec4<f32>(img, 1.0);
    }
    return vec4<f32>(l.rgb + img * l.a, 1.0);
}
