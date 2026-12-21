//! After the scene is drawn (into an HDR image): ambient occlusion from
//! the depth buffer, bloom, and the final picture (AO and bloom applied,
//! exposure, ACES tone mapping and sRGB in the filmic look), then FXAA.
//! Everything is made once at the backend's largest size; a frame uses the
//! top-left part of each image. See `post.wgsl`.

use rail_math::Mat4;
use rail_render::Look;
use std::num::NonZeroU64;

pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const LDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Bloom images: half size, quarter size, ... (at most this many).
const BLOOM_LEVELS: usize = 6;
/// `Post` in the shader: 2 matrices + 7 vec4.
const POST_FLOATS: usize = 2 * 16 + 7 * 4;
/// `Pass` in the shader: 3 vec4.
const PASS_FLOATS: usize = 3 * 4;

fn texture(device: &wgpu::Device, w: u32, h: u32, format: wgpu::TextureFormat, label: &str) -> (wgpu::Texture, wgpu::TextureView) {
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let v = t.create_view(&wgpu::TextureViewDescriptor::default());
    (t, v)
}

/// The shader of one pass: the common part and that pass's section.
fn module(device: &wgpu::Device, section: &str) -> wgpu::ShaderModule {
    let src = include_str!("post.wgsl");
    let common = src.split("//--- ").next().unwrap_or("");
    // The section's text after its name line.
    let body = src.split("//--- ").find(|s| s.starts_with(section)).and_then(|s| s.split_once('\n')).map_or("", |(_, b)| b);
    let code = format!("{common}\n{body}");
    device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(section), source: wgpu::ShaderSource::Wgsl(code.into()) })
}

fn tex_entry(binding: u32, depth: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: if depth { wgpu::TextureSampleType::Depth } else { wgpu::TextureSampleType::Float { filterable: true } },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn uniform_entry(binding: u32, size: usize) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: NonZeroU64::new((size * 4) as u64) },
        count: None,
    }
}

fn bytes_of(f: &[f32], out: &mut Vec<u8>) {
    out.clear();
    for x in f {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

struct Level {
    _tex: wgpu::Texture,
    view: wgpu::TextureView,
    w: u32,
    h: u32,
}

pub struct Post {
    pub hdr_view: wgpu::TextureView,
    _hdr: wgpu::Texture,
    _ao: (wgpu::Texture, wgpu::TextureView),
    _ao2: (wgpu::Texture, wgpu::TextureView),
    ldr: (wgpu::Texture, wgpu::TextureView),
    levels: Vec<Level>,
    uniforms: wgpu::Buffer,
    pass_bufs: Vec<wgpu::Buffer>,
    g0: wgpu::BindGroup,
    ssao_g1: wgpu::BindGroup,
    blur_g1: wgpu::BindGroup,
    comp_g1: wgpu::BindGroup,
    /// The composite's bind group with a color table (grading), made when
    /// the table changes: (its key, the group).
    comp_lut: Option<(u64, wgpu::BindGroup)>,
    comp_layout: wgpu::BindGroupLayout,
    _no_lut: (wgpu::Texture, wgpu::TextureView),
    fxaa_g1: wgpu::BindGroup,
    /// Down pass i reads (hdr or level i-1), up pass i reads level i.
    down_g1: Vec<wgpu::BindGroup>,
    up_g1: Vec<wgpu::BindGroup>,
    ssao: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    fxaa: wgpu::RenderPipeline,
    max: (u32, u32),
    data: Vec<f32>,
    bytes: Vec<u8>,
}

impl Post {
    /// Everything for frames up to `max_w × max_h`; `depth` is the scene's
    /// depth buffer (sampled for AO).
    pub fn new(device: &wgpu::Device, max_w: u32, max_h: u32, depth: &wgpu::TextureView) -> Post {
        let (hdr, hdr_view) = texture(device, max_w, max_h, HDR_FORMAT, "rail-hdr");
        let ao = texture(device, max_w, max_h, LDR_FORMAT, "rail-ao");
        let ao2 = texture(device, max_w, max_h, LDR_FORMAT, "rail-ao-blur");
        let ldr = texture(device, max_w, max_h, LDR_FORMAT, "rail-ldr");
        let mut levels = Vec::new();
        let (mut w, mut h) = (max_w, max_h);
        for i in 0..BLOOM_LEVELS {
            w = w.div_ceil(2);
            h = h.div_ceil(2);
            if i > 0 && (w < 4 || h < 4) {
                break;
            }
            let (t, v) = texture(device, w, h, HDR_FORMAT, "rail-bloom");
            levels.push(Level { _tex: t, view: v, w, h });
        }
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-post"), size: (POST_FLOATS * 4) as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let pass_bufs: Vec<wgpu::Buffer> = (0..levels.len() * 2)
            .map(|_| device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-bloom-pass"), size: (PASS_FLOATS * 4) as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false }))
            .collect();
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rail-post-linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let g0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rail-post-g0"),
            entries: &[uniform_entry(0, POST_FLOATS), wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None }],
        });
        let depth_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-post-depth"), entries: &[tex_entry(0, true)] });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-post-tex"), entries: &[tex_entry(0, false)] });
        let bloom_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-post-bloom"), entries: &[tex_entry(0, false), uniform_entry(1, PASS_FLOATS)] });
        let comp_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-post-comp"), entries: &[tex_entry(0, false), tex_entry(1, false), tex_entry(2, false), tex_entry(3, false)] });
        // Stands in for the color table when there is none (never read).
        let no_lut = texture(device, 1, 1, LDR_FORMAT, "rail-no-lut");
        let g0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-post-g0"),
            layout: &g0_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) }],
        });
        let one = |layout: &wgpu::BindGroupLayout, v: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rail-post-g1"), layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(v) }] })
        };
        let ssao_g1 = one(&depth_layout, depth);
        let blur_g1 = one(&tex_layout, &ao.1);
        let fxaa_g1 = one(&tex_layout, &ldr.1);
        let comp_g1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-post-comp"),
            layout: &comp_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&hdr_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&ao2.1) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&levels[0].view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&no_lut.1) },
            ],
        });
        let bloom_g1 = |v: &wgpu::TextureView, buf: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rail-bloom-g1"),
                layout: &bloom_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(v) }, wgpu::BindGroupEntry { binding: 1, resource: buf.as_entire_binding() }],
            })
        };
        let n = levels.len();
        let down_g1: Vec<_> = (0..n).map(|i| bloom_g1(if i == 0 { &hdr_view } else { &levels[i - 1].view }, &pass_bufs[i])).collect();
        let up_g1: Vec<_> = (1..n).map(|i| bloom_g1(&levels[i].view, &pass_bufs[n + i])).collect();
        let pipeline = |section: &str, entry: &str, g1: &wgpu::BindGroupLayout, format: wgpu::TextureFormat, add: bool| {
            let m = module(device, section);
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(section), bind_group_layouts: &[Some(&g0_layout), Some(g1)], immediate_size: 0 });
            let blend = add.then_some(wgpu::BlendState {
                color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
                alpha: wgpu::BlendComponent::OVER,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(section),
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &m, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState { module: &m, entry_point: Some(entry), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })] }),
                multiview_mask: None,
                cache: None,
            })
        };
        let ssao = pipeline("ssao", "fs_ssao", &depth_layout, LDR_FORMAT, false);
        let blur = pipeline("ao_blur", "fs_ao_blur", &tex_layout, LDR_FORMAT, false);
        let down = pipeline("bloom", "fs_down", &bloom_layout, HDR_FORMAT, false);
        let up = pipeline("bloom", "fs_up", &bloom_layout, HDR_FORMAT, true);
        let composite = pipeline("composite", "fs_composite", &comp_layout, LDR_FORMAT, false);
        let fxaa = pipeline("fxaa", "fs_fxaa", &tex_layout, LDR_FORMAT, false);
        Post {
            hdr_view,
            _hdr: hdr,
            _ao: ao,
            _ao2: ao2,
            ldr,
            levels,
            uniforms,
            pass_bufs,
            g0,
            ssao_g1,
            blur_g1,
            comp_g1,
            comp_lut: None,
            comp_layout,
            _no_lut: no_lut,
            fxaa_g1,
            down_g1,
            up_g1,
            ssao,
            blur,
            down,
            up,
            composite,
            fxaa,
            max: (max_w, max_h),
            data: Vec::with_capacity(POST_FLOATS),
            bytes: Vec::with_capacity(POST_FLOATS * 4),
        }
    }

    /// Record the passes: from the HDR image (and the depth buffer) to
    /// `out` (the frame's 8-bit image), for a `w × h` frame.
    /// `lut`: the color grading's table (its view and a key that changes
    /// when it does); `frame`: a frame counter (film grain).
    #[allow(clippy::too_many_arguments)]
    pub fn run(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder, out: &wgpu::TextureView, look: &Look, proj: &Mat4, w: u32, h: u32, lut: Option<(&wgpu::TextureView, u64)>, frame: u32) {
        let (w, h) = (w.clamp(1, self.max.0), h.clamp(1, self.max.1));
        let ssao_on = look.ssao > 0.0;
        let bloom_on = look.bloom > 0.0;
        // The frame's settings.
        self.data.clear();
        for m in [proj.inverse(), *proj] {
            for c in &m.cols {
                self.data.extend_from_slice(&[c.x, c.y, c.z, c.w]);
            }
        }
        self.data.extend_from_slice(&[w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32]);
        let gain = rail_raster::FILMIC_GAIN * look.exposure;
        self.data.extend_from_slice(&[if look.filmic { 1.0 } else { 0.0 }, gain, if ssao_on { look.ssao } else { 0.0 }, look.ssao_radius]);
        self.data.extend_from_slice(&[if bloom_on { look.bloom } else { 0.0 }, look.bloom_threshold, if look.fxaa { 1.0 } else { 0.0 }, 0.0]);
        // Color grading: saturation, contrast, vignette, grain; the tints
        // as multipliers (+ table strength, frame, on).
        let g = &look.grade;
        let graded = !g.is_neutral();
        let lut_on = graded && lut.is_some() && g.lut.is_some();
        let (ts, tm, th) = (g.tint_factor(g.shadows), g.tint_factor(g.midtones), g.tint_factor(g.highlights));
        self.data.extend_from_slice(&[g.saturation, g.contrast, g.vignette, g.grain]);
        self.data.extend_from_slice(&[ts.x, ts.y, ts.z, if lut_on { g.lut_strength } else { 0.0 }]);
        self.data.extend_from_slice(&[tm.x, tm.y, tm.z, (frame % 4096) as f32]);
        self.data.extend_from_slice(&[th.x, th.y, th.z, if graded { 1.0 } else { 0.0 }]);
        // The composite reads the table through its own bind group.
        if let Some((view, key)) = lut.filter(|_| lut_on) {
            if self.comp_lut.as_ref().is_none_or(|c| c.0 != key) {
                let g1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("rail-post-comp-lut"),
                    layout: &self.comp_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&self.hdr_view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self._ao2.1) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.levels[0].view) },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(view) },
                    ],
                });
                self.comp_lut = Some((key, g1));
            }
        }
        let comp_g1 = match (&self.comp_lut, lut_on) {
            (Some((_, g1)), true) => g1,
            _ => &self.comp_g1,
        };
        bytes_of(&self.data, &mut self.bytes);
        queue.write_buffer(&self.uniforms, 0, &self.bytes);
        let full = |enc: &mut wgpu::CommandEncoder, target: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>, pipe: &wgpu::RenderPipeline, g0: &wgpu::BindGroup, g1: &wgpu::BindGroup, vw: u32, vh: u32| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rail-post"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, vw as f32, vh as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, vw, vh);
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, g0, &[]);
            pass.set_bind_group(1, g1, &[]);
            pass.draw(0..3, 0..1);
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::WHITE);
        if ssao_on {
            full(enc, &self._ao.1, clear, &self.ssao, &self.g0, &self.ssao_g1, w, h);
            full(enc, &self._ao2.1, clear, &self.blur, &self.g0, &self.blur_g1, w, h);
        }
        if bloom_on {
            let n = self.levels.len();
            // The part of each level a w × h frame uses.
            let mut sizes = [(1u32, 1u32); BLOOM_LEVELS];
            let (mut lw, mut lh) = (w, h);
            for s in sizes.iter_mut().take(n) {
                lw = lw.div_ceil(2);
                lh = lh.div_ceil(2);
                *s = (lw.max(1), lh.max(1));
            }
            let src_dims = |i: usize| if i == 0 { (self.max.0, self.max.1, w, h) } else { (self.levels[i - 1].w, self.levels[i - 1].h, sizes[i - 1].0, sizes[i - 1].1) };
            for i in 0..n {
                let (sw, sh, uw, uh) = src_dims(i);
                let l = &self.levels[i];
                let p = [1.0 / sw as f32, 1.0 / sh as f32, (uw as f32 - 0.5) / sw as f32, (uh as f32 - 0.5) / sh as f32, 1.0 / l.w as f32, 1.0 / l.h as f32, 0.0, 0.0, look.bloom_threshold, 0.5, if i == 0 { 1.0 } else { 0.0 }, 0.0];
                bytes_of(&p, &mut self.bytes);
                queue.write_buffer(&self.pass_bufs[i], 0, &self.bytes);
            }
            for i in 1..n {
                let (l, d) = (&self.levels[i], &self.levels[i - 1]);
                let (uw, uh) = sizes[i];
                let p = [1.0 / l.w as f32, 1.0 / l.h as f32, (uw as f32 - 0.5) / l.w as f32, (uh as f32 - 0.5) / l.h as f32, 1.0 / d.w as f32, 1.0 / d.h as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
                bytes_of(&p, &mut self.bytes);
                queue.write_buffer(&self.pass_bufs[n + i], 0, &self.bytes);
            }
            for i in 0..n {
                let (vw, vh) = sizes[i];
                full(enc, &self.levels[i].view, wgpu::LoadOp::Clear(wgpu::Color::BLACK), &self.down, &self.g0, &self.down_g1[i], vw, vh);
            }
            for i in (1..n).rev() {
                let (vw, vh) = sizes[i - 1];
                full(enc, &self.levels[i - 1].view, wgpu::LoadOp::Load, &self.up, &self.g0, &self.up_g1[i - 1], vw, vh);
            }
        }
        if look.fxaa {
            full(enc, &self.ldr.1, clear, &self.composite, &self.g0, comp_g1, w, h);
            full(enc, out, clear, &self.fxaa, &self.g0, &self.fxaa_g1, w, h);
        } else {
            full(enc, out, clear, &self.composite, &self.g0, comp_g1, w, h);
        }
    }
}
