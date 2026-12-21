//! Showing frames straight in a window: the GPU's image goes to the
//! window's surface, with no read-back. The CPU's 2D / UI layer (see
//! `rail_render::LAYER_CLEAR`) is uploaded only where it changed and drawn
//! over it; when it is empty it is not used at all.
//!
//! Attach with [`present_to_window`]. If the surface is lost, the backend
//! goes back to reading frames back (`presents()` turns false).

use crate::{uniform_entry, WgpuBackend};
use rail_render::{RenderBackend, LAYER_CLEAR};

const LAYER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub(crate) struct Direct {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// What the pipeline writes (the surface's format without sRGB: the
    /// image's colors are already the screen's).
    view_format: wgpu::TextureFormat,
    reconfigure: bool,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    uniforms: wgpu::Buffer,
    layer: wgpu::Texture,
    layer_size: (u32, u32),
    layer_empty: bool,
    bind: wgpu::BindGroup,
    /// Milliseconds the last present waited for a surface image (VSync).
    pub(crate) wait_ms: f32,
    /// Sprites and the game UI drawn as quads over the frame.
    pub(crate) quads: crate::quads::Quads,
}

/// Let `gpu` (a wgpu backend) show its frames in `window` itself.
/// `vsync`: wait for the screen's refresh.
pub fn present_to_window(gpu: &mut dyn RenderBackend, window: impl Into<wgpu::SurfaceTarget<'static>>, vsync: bool) -> Result<(), String> {
    let g = gpu.as_any_mut().and_then(|a| a.downcast_mut::<WgpuBackend>()).ok_or("the game is not drawn on the GPU")?;
    g.attach(window.into(), vsync)
}

/// Where a `w × h` image lands aspect-fit in a `ow × oh` window.
fn fit(w: u32, h: u32, ow: u32, oh: u32) -> (u32, u32, u32, u32) {
    let scale = (ow as f32 / w.max(1) as f32).min(oh as f32 / h.max(1) as f32);
    let dw = ((w as f32 * scale).round() as u32).clamp(1, ow.max(1));
    let dh = ((h as f32 * scale).round() as u32).clamp(1, oh.max(1));
    ((ow.saturating_sub(dw)) / 2, (oh.saturating_sub(dh)) / 2, dw, dh)
}

fn layer_texture(device: &wgpu::Device, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rail-layer"),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: LAYER_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
        count: None,
    }
}

fn bind_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, uniforms: &wgpu::Buffer, image: &wgpu::TextureView, layer: &wgpu::Texture, sampler: &wgpu::Sampler) -> wgpu::BindGroup {
    let layer_view = layer.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rail-present"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(image) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&layer_view) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// Pixels (`0xTTRRGGBB`) as the layer texture's bytes (B, G, R, T).
fn layer_bytes(out: &mut Vec<u8>, px: &[u32]) {
    out.clear();
    out.reserve(px.len() * 4);
    for p in px {
        out.extend_from_slice(&p.to_le_bytes());
    }
}

impl WgpuBackend {
    /// VSync on or off (the surface is set up again before the next frame).
    pub(crate) fn set_present_vsync(&mut self, on: bool) {
        if let Some(d) = self.direct.as_mut() {
            let mode = if on { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
            if d.config.present_mode != mode {
                d.config.present_mode = mode;
                d.reconfigure = true;
            }
        }
    }

    pub(crate) fn attach(&mut self, target: wgpu::SurfaceTarget<'static>, vsync: bool) -> Result<(), String> {
        let surface = self.instance.create_surface(target).map_err(|e| format!("window surface: {e}"))?;
        if !self.adapter.is_surface_supported(&surface) {
            return Err(format!("{} cannot show images in this window", self.adapter_name));
        }
        let caps = surface.get_capabilities(&self.adapter);
        let first = *caps.formats.first().ok_or("the window offers no image format")?;
        let format = caps.formats.iter().copied().find(|f| f.remove_srgb_suffix() == *f).unwrap_or(first);
        let view_format = format.remove_srgb_suffix();
        let mut config = surface.get_default_config(&self.adapter, 1, 1).ok_or("the window's surface cannot be set up")?;
        config.usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        config.format = format;
        config.view_formats = if view_format != format { vec![view_format] } else { Vec::new() };
        config.present_mode = if vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
        config.desired_maximum_frame_latency = 2;

        let device = &self.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rail-present"), source: wgpu::ShaderSource::Wgsl(include_str!("present.wgsl").into()) });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rail-present"),
            entries: &[
                uniform_entry(0, false, 16),
                texture_entry(1),
                texture_entry(2),
                wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-present"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let targets = [Some(wgpu::ColorTargetState { format: view_format, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rail-present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_present"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_present"), compilation_options: Default::default(), targets: &targets }),
            multiview_mask: None,
            cache: None,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-present"), size: 16, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        // Until the first layer arrives: one clear pixel.
        let layer = layer_texture(device, 1, 1);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &layer, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &LAYER_CLEAR.to_le_bytes(),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        // Nearest, clamped: the same pixels as the software path.
        let bind = bind_group(device, &layout, &uniforms, &self.color_view, &layer, &self.samplers[0]);
        let quads = crate::quads::Quads::new(device, view_format, &self.g2_layout);
        self.direct = Some(Direct { surface, config, view_format, reconfigure: true, pipeline, layout, uniforms, layer, layer_size: (1, 1), layer_empty: true, bind, wait_ms: 0.0, quads });
        Ok(())
    }

    pub(crate) fn upload_layer(&mut self, px: &[u32], w: usize, h: usize, rows: (usize, usize), empty: bool) {
        let Some(d) = self.direct.as_mut() else { return };
        d.layer_empty = empty;
        let (w32, h32) = (w as u32, h as u32);
        if w == 0 || h == 0 || px.len() < w * h {
            return;
        }
        if d.layer_size != (w32, h32) {
            d.layer = layer_texture(&self.device, w32, h32);
            d.layer_size = (w32, h32);
            d.bind = bind_group(&self.device, &d.layout, &d.uniforms, &self.color_view, &d.layer, &self.samplers[0]);
        }
        // A new texture needs every row; otherwise the rows that changed.
        let (y0, y1) = (rows.0.min(h), rows.1.min(h));
        if y1 <= y0 {
            return;
        }
        layer_bytes(&mut self.bytes, &px[y0 * w..y1 * w]);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &d.layer, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: y0 as u32, z: 0 }, aspect: wgpu::TextureAspect::All },
            &self.bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w32 * 4), rows_per_image: Some((y1 - y0) as u32) },
            wgpu::Extent3d { width: w32, height: (y1 - y0) as u32, depth_or_array_layers: 1 },
        );
    }

    /// Draw `list` alone over a `background` image (checks and tests: the
    /// same pass `present` uses, into an image read back as `0x00RRGGBB`).
    pub fn quads_image(&mut self, list: &rail_render::Draw2DList, background: &[u32]) -> Vec<u32> {
        let (w, h) = (list.w as u32, list.h as u32);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rail-quads-check"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        for p in background.iter().take((w * h) as usize) {
            bytes.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]);
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        let mut quads = crate::quads::Quads::new(&self.device, format, &self.g2_layout);
        let mut ids = Vec::new();
        for q in &list.quads {
            if let rail_render::QuadTex::Texture(t) = q.tex {
                ids.push((t, self.ensure_texture(t)));
            }
        }
        quads.fonts(&self.device, &self.queue, &self.g2_layout, &self.samplers[2], list);
        quads.prepare(&self.device, &self.queue, list, |t| match t {
            rail_render::QuadTex::Texture(h) => ids.iter().find(|x| x.0 == h).and_then(|x| x.1).map_or(crate::quads::Bind::White, crate::quads::Bind::Texture),
            rail_render::QuadTex::Font(id) => crate::quads::Bind::Font(id),
            rail_render::QuadTex::None => crate::quads::Bind::White,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let row = (w * 4).div_ceil(256) * 256;
        let read = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-quads-read"), size: (row * h) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rail-quads-check") });
        {
            let att = [Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })];
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor { label: Some("rail-quads-check"), color_attachments: &att, depth_stencil_attachment: None, timestamp_writes: None, occlusion_query_set: None, multiview_mask: None });
            let (textures, white) = (&self.textures, &self.white);
            let q = &quads;
            q.draw(&mut pass, |b| match b {
                crate::quads::Bind::Texture(i) => textures.get(i).and_then(|x| x.as_ref()).map_or(white, |x| &x.bind),
                crate::quads::Bind::Font(id) => q.font_bind(id).unwrap_or(white),
                crate::quads::Bind::White => white,
            });
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &read, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(enc.finish()));
        let slice = read.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        let mut out = vec![0u32; (w * h) as usize];
        let Ok(view) = slice.get_mapped_range() else { return out };
        let data: &[u8] = &view;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let o = y * row as usize + x * 4;
                out[y * w as usize + x] = (data[o] as u32) << 16 | (data[o + 1] as u32) << 8 | data[o + 2] as u32;
            }
        }
        out
    }

    /// This frame's 2D quads (sprites, the game UI), drawn by `present`.
    pub(crate) fn set_quads(&mut self, list: &rail_render::Draw2DList) {
        if self.direct.is_none() {
            return;
        }
        // Textures the quads use, uploaded when new or changed.
        let mut ids: Vec<Option<usize>> = Vec::with_capacity(list.quads.len().min(64));
        let mut last: Option<(rail_render::TextureHandle, Option<usize>)> = None;
        for q in &list.quads {
            if let rail_render::QuadTex::Texture(t) = q.tex {
                if last.map(|l| l.0) != Some(t) {
                    let i = self.ensure_texture(t);
                    last = Some((t, i));
                    ids.push(i);
                }
            }
        }
        let Some(d) = self.direct.as_mut() else { return };
        d.quads.fonts(&self.device, &self.queue, &self.g2_layout, &self.samplers[2], list);
        let mut k = 0;
        let mut prev: Option<rail_render::TextureHandle> = None;
        let mut cur: Option<usize> = None;
        d.quads.prepare(&self.device, &self.queue, list, |t| match t {
            rail_render::QuadTex::Texture(h) => {
                if prev != Some(h) {
                    prev = Some(h);
                    cur = ids.get(k).copied().flatten();
                    k += 1;
                }
                cur.map_or(crate::quads::Bind::White, crate::quads::Bind::Texture)
            }
            rail_render::QuadTex::Font(id) => crate::quads::Bind::Font(id),
            rail_render::QuadTex::None => crate::quads::Bind::White,
        });
    }

    /// Show the last frame. `false`: the surface is gone (back to read-back).
    pub(crate) fn present_frame(&mut self, win_w: usize, win_h: usize, out_w: usize, out_h: usize) -> bool {
        let (iw, ih, mw, mh) = (self.w, self.h, self.max_w, self.max_h);
        let Some(d) = self.direct.as_mut() else { return false };
        d.wait_ms = 0.0;
        if win_w == 0 || win_h == 0 {
            // Minimized: nothing to show.
            return true;
        }
        let (ww, wh) = (win_w as u32, win_h as u32);
        if d.reconfigure || d.config.width != ww || d.config.height != wh {
            d.config.width = ww;
            d.config.height = wh;
            d.surface.configure(&self.device, &d.config);
            d.reconfigure = false;
        }
        let t0 = std::time::Instant::now();
        let frame = match d.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                d.reconfigure = true;
                t
            }
            // Covered, minimized or slow: skip this frame.
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return true,
            wgpu::CurrentSurfaceTexture::Outdated => {
                d.reconfigure = true;
                return true;
            }
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Validation => {
                eprintln!("WARNING: the GPU lost the window's surface; showing frames the slower way");
                self.direct = None;
                return false;
            }
        };
        d.wait_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let u = [iw as f32 / mw as f32, ih as f32 / mh as f32, if d.layer_empty { 0.0 } else { 1.0 }, 0.0f32];
        let mut ub = [0u8; 16];
        for (i, f) in u.iter().enumerate() {
            ub[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
        }
        self.queue.write_buffer(&d.uniforms, 0, &ub);
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(d.view_format), ..Default::default() });
        let (x0, y0, dw, dh) = fit(out_w as u32, out_h as u32, ww, wh);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rail-present") });
        {
            let att = [Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })];
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rail-present"),
                color_attachments: &att,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x0 as f32, y0 as f32, dw as f32, dh as f32, 0.0, 1.0);
            pass.set_pipeline(&d.pipeline);
            pass.set_bind_group(0, &d.bind, &[]);
            pass.draw(0..3, 0..1);
            let (textures, white) = (&self.textures, &self.white);
            let quads = &d.quads;
            quads.draw(&mut pass, |b| match b {
                crate::quads::Bind::Texture(i) => textures.get(i).and_then(|x| x.as_ref()).map_or(white, |x| &x.bind),
                crate::quads::Bind::Font(id) => quads.font_bind(id).unwrap_or(white),
                crate::quads::Bind::White => white,
            });
        }
        self.queue.submit(Some(enc.finish()));
        self.queue.present(frame);
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fit_and_layer_bytes() {
        assert_eq!(super::fit(1280, 720, 1280, 720), (0, 0, 1280, 720));
        assert_eq!(super::fit(1280, 720, 1920, 1200), (0, 60, 1920, 1080));
        let mut b = Vec::new();
        super::layer_bytes(&mut b, &[0xff00_0000, 0x0012_3456]);
        // B, G, R, transparency: a Bgra8Unorm texel with alpha = transparency.
        assert_eq!(b, [0x00, 0x00, 0x00, 0xff, 0x56, 0x34, 0x12, 0x00]);
    }
}
