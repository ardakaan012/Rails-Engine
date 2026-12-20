// 2D over the frame, in window pixels: sprites and the game UI as quads
// (rail_render::Quad2D). Kinds: 0 rounded box, 1 its border, 2 image,
// 3 SDF glyph. Colors are the screen's (like the 3D image's), straight
// alpha.

struct Frame2 {
    size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> f: Frame2;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;

struct Inst {
    @location(0) ch: vec4<f32>,     // center.xy, half.xy
    @location(1) uv: vec4<f32>,     // u0 v0 u1 v1
    @location(2) color: vec4<f32>,
    @location(3) clip: vec4<f32>,   // x0 y0 x1 y1
    @location(4) misc: vec4<f32>,   // rot, kind, radius, border
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) clip: vec4<f32>,
    @location(4) misc: vec4<f32>,
    @location(5) half: vec2<f32>,
    @location(6) at: vec2<f32>,
};

@vertex
fn vs_quad(@builtin(vertex_index) vi: u32, i: Inst) -> VOut {
    // Two triangles: corners (-1,-1) (1,-1) (1,1) (-1,-1) (1,1) (-1,1).
    var cs = array<vec2<f32>, 6>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(-1.0, 1.0));
    let c = cs[vi];
    // Half a pixel more around boxes, for their smooth edge.
    let grow = select(0.0, 1.0, i.misc.y < 1.5);
    let half = i.ch.zw + vec2<f32>(grow);
    let l = c * half;
    let r = i.misc.x;
    let p = i.ch.xy + vec2<f32>(l.x * cos(r) - l.y * sin(r), l.x * sin(r) + l.y * cos(r));
    var o: VOut;
    o.pos = vec4<f32>(p.x / f.size.x * 2.0 - 1.0, 1.0 - p.y / f.size.y * 2.0, 0.0, 1.0);
    o.local = l;
    let t = (c + vec2<f32>(1.0)) * 0.5 * (half / max(i.ch.zw, vec2<f32>(0.0001))) - (half - i.ch.zw) / max(2.0 * i.ch.zw, vec2<f32>(0.0001));
    o.uv = mix(i.uv.xy, i.uv.zw, t);
    o.color = i.color;
    o.clip = i.clip;
    o.misc = i.misc;
    o.half = i.ch.zw;
    o.at = p;
    return o;
}

fn round_box(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs_quad(v: VOut) -> @location(0) vec4<f32> {
    if (v.at.x < v.clip.x || v.at.y < v.clip.y || v.at.x >= v.clip.z || v.at.y >= v.clip.w) {
        discard;
    }
    let kind = i32(v.misc.y + 0.5);
    var rgb = v.color.rgb;
    var a = v.color.a;
    // Sampled for every kind (uniform control flow); boxes use a white texel.
    let t = textureSample(tex, smp, v.uv);
    if (kind <= 1) {
        let d = round_box(v.local, v.half, min(v.misc.z, min(v.half.x, v.half.y)));
        var cover = clamp(0.5 - d, 0.0, 1.0);
        if (kind == 1) {
            cover = cover * clamp(0.5 + d + v.misc.w, 0.0, 1.0);
        }
        a = a * cover;
    } else if (kind == 2) {
        rgb = rgb * t.rgb;
        a = a * t.a;
    } else {
        let cover = clamp((t.r - 0.5) / max(v.misc.w, 0.0001) + 0.5, 0.0, 1.0);
        a = a * cover;
    }
    if (a <= 0.002) {
        discard;
    }
    return vec4<f32>(rgb, a);
}
