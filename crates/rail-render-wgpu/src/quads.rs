//! The 2D pass over a frame shown in the window: `rail_render::Draw2DList`
//! quads (sprites, the game UI, text) drawn by `quads.wgsl` after the 3D
//! image, at the window's resolution. Instances are written once a frame;
//! consecutive quads with the same texture are one draw.

use crate::uniform_entry;
use rail_render::{Draw2DList, QuadKind, QuadTex};

/// Floats per instance (see `quads.wgsl`: five vec4).
const INST_FLOATS: usize = 20;

/// What a run of quads is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bind {
    White,
    Texture(usize),
    Font(u32),
}

pub(crate) struct Quads {
    pipeline: wgpu::RenderPipeline,
    uniforms: wgpu::Buffer,
    frame_bind: wgpu::BindGroup,
    instances: wgpu::Buffer,
    cap: usize,
    bytes: Vec<u8>,
    /// This frame's draws: (what, first instance, count).
    pub(crate) batches: Vec<(Bind, u32, u32)>,
    /// Font atlases on the GPU: (id, texture, bind group).
    fonts: Vec<(u32, wgpu::Texture, wgpu::BindGroup)>,
}

impl Quads {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat, tex_layout: &wgpu::BindGroupLayout) -> Quads {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rail-quads"), source: wgpu::ShaderSource::Wgsl(include_str!("quads.wgsl").into()) });
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-quads-frame"), entries: &[uniform_entry(0, false, 16)] });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-quads"), bind_group_layouts: &[Some(&frame_layout), Some(tex_layout)], immediate_size: 0 });
        let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4];
        let buffers = [Some(wgpu::VertexBufferLayout { array_stride: (INST_FLOATS * 4) as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &attrs })];
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::SrcAlpha, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let targets = [Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rail-quads"),
            layout: Some(&layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_quad"), compilation_options: Default::default(), buffers: &buffers },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_quad"), compilation_options: Default::default(), targets: &targets }),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-quads-frame"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let frame_bind = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rail-quads-frame"), layout: &frame_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() }] });
        let cap = 1024;
        let instances = Self::buffer(device, cap);
        Quads { pipeline, uniforms, frame_bind, instances, cap, bytes: Vec::with_capacity(cap * INST_FLOATS * 4), batches: Vec::with_capacity(64), fonts: Vec::new() }
    }

    fn buffer(device: &wgpu::Device, n: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-quads"), size: (n * INST_FLOATS * 4) as u64, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    }

    /// Upload new font atlases of `list`.
    pub(crate) fn fonts(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, tex_layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, list: &Draw2DList) {
        for f in &list.fonts {
            if self.fonts.iter().any(|x| x.0 == f.id) || f.w == 0 || f.h == 0 || f.texels.len() < f.w * f.h {
                continue;
            }
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rail-font"),
                size: wgpu::Extent3d { width: f.w as u32, height: f.h as u32, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            // Rows padded to 256 bytes for the copy.
            let row = (f.w as u32).div_ceil(256) * 256;
            let mut data = vec![0u8; (row as usize) * f.h];
            for y in 0..f.h {
                data[y * row as usize..y * row as usize + f.w].copy_from_slice(&f.texels[y * f.w..(y + 1) * f.w]);
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(f.h as u32) },
                wgpu::Extent3d { width: f.w as u32, height: f.h as u32, depth_or_array_layers: 1 },
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rail-font"),
                layout: tex_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) }],
            });
            self.fonts.push((f.id, texture, bind));
        }
    }

    pub(crate) fn font_bind(&self, id: u32) -> Option<&wgpu::BindGroup> {
        self.fonts.iter().find(|f| f.0 == id).map(|f| &f.2)
    }

    /// Write this frame's instances; `bind_of` says what each quad's
    /// texture is (None: the texture is missing, drawn plain).
    pub(crate) fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, list: &Draw2DList, mut bind_of: impl FnMut(QuadTex) -> Bind) {
        self.batches.clear();
        self.bytes.clear();
        let mut u = [0u8; 16];
        u[0..4].copy_from_slice(&list.w.to_le_bytes());
        u[4..8].copy_from_slice(&list.h.to_le_bytes());
        queue.write_buffer(&self.uniforms, 0, &u);
        for (i, q) in list.quads.iter().enumerate() {
            let kind = match q.kind {
                QuadKind::Fill => 0.0f32,
                QuadKind::Border => 1.0,
                QuadKind::Image => 2.0,
                QuadKind::Glyph => 3.0,
            };
            let b = match q.tex {
                QuadTex::None => Bind::White,
                t => bind_of(t),
            };
            // A missing texture: a plain box of the quad's color.
            let kind = if b == Bind::White && kind >= 2.0 { 0.0 } else { kind };
            let v = [q.center.x, q.center.y, q.half.x, q.half.y, q.uv[0], q.uv[1], q.uv[2], q.uv[3], q.color[0], q.color[1], q.color[2], q.color[3], q.clip[0], q.clip[1], q.clip[2], q.clip[3], q.rot, kind, q.radius, q.border];
            for x in v {
                self.bytes.extend_from_slice(&x.to_le_bytes());
            }
            match self.batches.last_mut() {
                Some(last) if last.0 == b => last.2 += 1,
                _ => self.batches.push((b, i as u32, 1)),
            }
        }
        let n = list.quads.len();
        if n > self.cap {
            self.cap = n.next_power_of_two();
            self.instances = Self::buffer(device, self.cap);
        }
        if !self.bytes.is_empty() {
            queue.write_buffer(&self.instances, 0, &self.bytes);
        }
    }

    /// Draw the prepared quads in `pass` (its viewport set to the frame).
    pub(crate) fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, binds: impl Fn(Bind) -> &'a wgpu::BindGroup) {
        if self.batches.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.frame_bind, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        for &(b, first, count) in &self.batches {
            pass.set_bind_group(1, binds(b), &[]);
            pass.draw(0..6, first..first + count);
        }
    }
}
