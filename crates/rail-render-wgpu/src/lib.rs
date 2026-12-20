//! rail-render-wgpu: render backend #2 for strong PCs (Vulkan, DX12, Metal,
//! GL through wgpu 31). The whole 3D frame runs on the GPU: meshes and
//! textures stay in GPU memory (re-uploaded only when their version
//! changes), transforms, per-pixel lighting, textures, materials, sun
//! shadows (a depth map, filtered comparison), fog, the vision mask and
//! the sky are drawn by shaders. It draws what the software renderer draws
//! from the same `FrameDesc` and `DrawList`.
//!
//! The image is read back into a CPU image (2D sprites and the UI are drawn
//! on it, and the editor shows it), or, attached to a game window with
//! [`present_to_window`], shown in the window straight from the GPU with
//! the CPU's 2D / UI drawn as a layer over it (see `present`).
#![forbid(unsafe_code)]

pub mod pack;
mod post;
mod quads;
mod present;

pub use present::present_to_window;

use pack::{DRAW_FLOATS, GLOBALS_FLOATS, VERTEX_BYTES};
use rail_raster::{draw_sprites, lock_band, Framebuffer};
use rail_render::{BackendInfo, BackendStats, DrawCmd, DrawList, Frame2D, FrameDesc, MeshStore, RenderBackend, ShadowFit, SkyKind, SpriteList, TextureHandle, TextureStore};
use std::future::Future;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use wgpu::util::DeviceExt;

/// Minimal executor for wgpu's futures (safe std `Wake`, no extra crate).
pub fn block_on<F: Future>(f: F) -> F::Output {
    struct ThreadWaker(std::thread::Thread);
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut f = std::pin::pin!(f);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

#[derive(Debug)]
pub enum GpuInitError {
    NoAdapter(String),
    /// Only a software (CPU) adapter: Rail's own software renderer is faster.
    SoftwareAdapter(String),
    Device(String),
}

impl std::fmt::Display for GpuInitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GpuInitError::NoAdapter(e) => write!(f, "no GPU adapter: {e}"),
            GpuInitError::SoftwareAdapter(n) => write!(f, "only a software GPU adapter ({n})"),
            GpuInitError::Device(e) => write!(f, "GPU device request failed: {e}"),
        }
    }
}

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

struct GpuMesh {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    count: u32,
    version: u32,
    bounds: (rail_math::Vec3, f32),
}

struct GpuTexture {
    _texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    version: u32,
    sampler: (bool, bool),
}

pub struct WgpuBackend {
    /// Kept to make a window's surface later (`present_to_window`).
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    /// Showing frames in a window (no read-back), when attached.
    direct: Option<present::Direct>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    main: wgpu::RenderPipeline,
    two_sided: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    g0_layout: wgpu::BindGroupLayout,
    g1_layout: wgpu::BindGroupLayout,
    g2_layout: wgpu::BindGroupLayout,
    globals: wgpu::Buffer,
    shadow_globals: wgpu::Buffer,
    shadow_g0: wgpu::BindGroup,
    g0: wgpu::BindGroup,
    cmp_sampler: wgpu::Sampler,
    /// Linear × repeat.
    samplers: [wgpu::Sampler; 4],
    draws: wgpu::Buffer,
    draw_cap: usize,
    draw_stride: u64,
    g1: wgpu::BindGroup,
    white: wgpu::BindGroup,
    _white_tex: wgpu::Texture,
    /// A flat normal map (for surfaces without one).
    flat_normal: wgpu::BindGroup,
    _flat_normal_tex: wgpu::Texture,
    /// HDR image, AO, bloom, tone mapping, FXAA (see `post`).
    post: post::Post,
    textures: Vec<Option<GpuTexture>>,
    store: Option<Arc<TextureStore>>,
    meshes: Vec<Option<GpuMesh>>,
    imm: wgpu::Buffer,
    imm_cap: u64,
    _shadow_tex: wgpu::Texture,
    shadow_view: wgpu::TextureView,
    shadow_size: u32,
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    readback: wgpu::Buffer,
    w: u32,
    h: u32,
    max_w: u32,
    max_h: u32,
    padded_row: u32,
    /// The read-back image (2D and UI are drawn on it on the CPU).
    cpu: Framebuffer,
    xmap: Vec<u32>,
    stats: BackendStats,
    adapter_name: String,
    // Per-frame scratch, kept between frames (no allocation once warm).
    draw_data: Vec<f32>,
    imm_data: Vec<f32>,
    two_sided_data: Vec<f32>,
    items: Vec<Item>,
    globals_data: Vec<f32>,
    bytes: Vec<u8>,
    /// Set by the read-back's callback.
    mapped: Arc<AtomicBool>,
}

fn depth_texture(device: &wgpu::Device, w: u32, h: u32, label: &str, sampled: bool) -> wgpu::Texture {
    let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    if sampled {
        usage |= wgpu::TextureUsages::TEXTURE_BINDING;
    }
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn uniform_entry(binding: u32, dynamic: bool, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: dynamic, min_binding_size: NonZeroU64::new(size) },
        count: None,
    }
}

impl WgpuBackend {
    /// Create the backend for up to `max_w × max_h` pixels. Refuses software
    /// (CPU) adapters: the engine's own software renderer is faster there.
    pub fn new(max_w: u32, max_h: u32) -> Result<Self, GpuInitError> {
        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() }))
            .map_err(|e| GpuInitError::NoAdapter(format!("{e:?}")))?;
        let info = adapter.get_info();
        // RAIL_GPU_ALLOW_SOFTWARE=1: accept one anyway (testing the GPU path
        // on machines without a GPU, e.g. with Mesa's lavapipe).
        if info.device_type == wgpu::DeviceType::Cpu && std::env::var_os("RAIL_GPU_ALLOW_SOFTWARE").is_none_or(|v| v != "1") {
            return Err(GpuInitError::SoftwareAdapter(info.name));
        }
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("rail"), required_limits: limits_for(&adapter), ..Default::default() }))
            .map_err(|e| GpuInitError::Device(format!("{e:?}")))?;
        let (max_w, max_h) = (max_w.max(1), max_h.max(1));

        // Bind group layouts: 0 frame, 1 draw (dynamic offset), 2 texture.
        let g0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rail-g0"),
            entries: &[
                uniform_entry(0, false, (GLOBALS_FLOATS * 4) as u64),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison), count: None },
            ],
        });
        let g1_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-g1"), entries: &[uniform_entry(0, true, (DRAW_FLOATS * 4) as u64)] });
        let g2_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rail-g2"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
            ],
        });
        let shadow_g0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-shadow-g0"), entries: &[uniform_entry(0, false, 64)] });
        let main_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-main"), bind_group_layouts: &[Some(&g0_layout), Some(&g1_layout), Some(&g2_layout), Some(&g2_layout)], immediate_size: 0 });
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-shadow"), bind_group_layouts: &[Some(&shadow_g0_layout), Some(&g1_layout)], immediate_size: 0 });

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rail-main"), source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()) });
        let shadow_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rail-shadow"), source: wgpu::ShaderSource::Wgsl(include_str!("shadow.wgsl").into()) });
        let attrs = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 24, shader_location: 2 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 36, shader_location: 3 },
        ];
        let buffers = [Some(wgpu::VertexBufferLayout { array_stride: VERTEX_BYTES, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs })];
        let pos_only = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 }];
        let shadow_buffers = [Some(wgpu::VertexBufferLayout { array_stride: VERTEX_BYTES, step_mode: wgpu::VertexStepMode::Vertex, attributes: &pos_only })];
        // The scene is drawn in HDR (post.rs makes the final image).
        let targets = [Some(wgpu::ColorTargetState { format: post::HDR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let depth = |write: bool, cmp: wgpu::CompareFunction| {
            Some(wgpu::DepthStencilState { format: DEPTH_FORMAT, depth_write_enabled: Some(write), depth_compare: Some(cmp), stencil: Default::default(), bias: Default::default() })
        };
        let mesh_pipeline = |label: &str, cull: Option<wgpu::Face>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&main_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &buffers },
                primitive: wgpu::PrimitiveState { front_face: wgpu::FrontFace::Ccw, cull_mode: cull, ..Default::default() },
                depth_stencil: depth(true, wgpu::CompareFunction::Less),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_main"), compilation_options: Default::default(), targets: &targets }),
                multiview_mask: None,
                cache: None,
            })
        };
        let main = mesh_pipeline("rail-mesh", Some(wgpu::Face::Back));
        let two_sided = mesh_pipeline("rail-mesh-2s", None);
        let sky = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rail-sky"),
            layout: Some(&main_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_sky"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: depth(false, wgpu::CompareFunction::LessEqual),
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_sky"), compilation_options: Default::default(), targets: &targets }),
            multiview_mask: None,
            cache: None,
        });
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rail-shadow"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState { module: &shadow_module, entry_point: Some("vs_shadow"), compilation_options: Default::default(), buffers: &shadow_buffers },
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            // Slope-scaled bias, as the software renderer's shadow map:
            // surfaces steep to the light don't shadow themselves in stripes.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 0, slope_scale: rail_raster::shadow::SLOPE_SCALE, clamp: 0.02 },
            }),
            multisample: wgpu::MultisampleState::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });

        let globals = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-globals"), size: (GLOBALS_FLOATS * 4) as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let shadow_globals = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-shadow-globals"), size: 64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let shadow_g0 = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rail-shadow-g0"), layout: &shadow_g0_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: shadow_globals.as_entire_binding() }] });
        let sampler = |linear: bool, repeat: bool| {
            let filter = if linear { wgpu::FilterMode::Linear } else { wgpu::FilterMode::Nearest };
            let address = if repeat { wgpu::AddressMode::Repeat } else { wgpu::AddressMode::ClampToEdge };
            device.create_sampler(&wgpu::SamplerDescriptor { label: Some("rail-sampler"), address_mode_u: address, address_mode_v: address, address_mode_w: address, mag_filter: filter, min_filter: filter, ..Default::default() })
        };
        let samplers = [sampler(false, false), sampler(false, true), sampler(true, false), sampler(true, true)];
        let cmp_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rail-shadow-cmp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        // A 1×1 white texture for untextured surfaces.
        let white_tex = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: Some("rail-white"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255, 255, 255, 255],
        );
        let white_view = white_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let white = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-white"),
            layout: &g2_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&white_view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&samplers[1]) }],
        });
        let flat_normal_tex = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: Some("rail-flat-normal"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[128, 128, 255, 255],
        );
        let flat_view = flat_normal_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let flat_normal = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-flat-normal"),
            layout: &g2_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&flat_view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&samplers[1]) }],
        });
        let shadow_size = 1024;
        let shadow_tex = depth_texture(&device, shadow_size, shadow_size, "rail-shadow-map", true);
        let shadow_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let g0 = Self::make_g0(&device, &g0_layout, &globals, &shadow_view, &cmp_sampler);
        let align = device.limits().min_uniform_buffer_offset_alignment as u64;
        let draw_stride = ((DRAW_FLOATS * 4) as u64).div_ceil(align.max(1)) * align.max(1);
        let draw_cap = 1024;
        let draws = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-draws"), size: draw_stride * draw_cap as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let g1 = Self::make_g1(&device, &g1_layout, &draws);
        let imm_cap = 64 * 1024;
        let imm = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-immediate"), size: imm_cap, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });

        let size = wgpu::Extent3d { width: max_w, height: max_h, depth_or_array_layers: 1 };
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rail-color"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            // Sampled when shown straight in a window (present.rs).
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        // Sampled by the AO pass.
        let depth_tex = depth_texture(&device, max_w, max_h, "rail-depth", true);
        let color_view = color.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let post = post::Post::new(&device, max_w, max_h, &depth_view);
        let padded_row = pack::padded_row(max_w);
        let readback = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-readback"), size: (padded_row * max_h) as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        Ok(WgpuBackend {
            instance,
            adapter,
            direct: None,
            device,
            queue,
            main,
            two_sided,
            sky,
            shadow,
            g0_layout,
            g1_layout,
            g2_layout,
            globals,
            shadow_globals,
            shadow_g0,
            g0,
            cmp_sampler,
            samplers,
            draws,
            draw_cap,
            draw_stride,
            g1,
            white,
            _white_tex: white_tex,
            flat_normal,
            _flat_normal_tex: flat_normal_tex,
            post,
            textures: Vec::new(),
            store: None,
            meshes: Vec::new(),
            imm,
            imm_cap,
            _shadow_tex: shadow_tex,
            shadow_view,
            shadow_size,
            color,
            color_view,
            depth_view,
            readback,
            w: max_w,
            h: max_h,
            max_w,
            max_h,
            padded_row,
            cpu: Framebuffer::new(max_w as usize, max_h as usize, 1),
            xmap: vec![0; max_w as usize * 4],
            stats: BackendStats::default(),
            adapter_name,
            draw_data: Vec::new(),
            imm_data: Vec::new(),
            two_sided_data: Vec::new(),
            items: Vec::new(),
            globals_data: Vec::with_capacity(GLOBALS_FLOATS),
            bytes: Vec::new(),
            mapped: Arc::new(AtomicBool::new(false)),
        })
    }

    fn make_g0(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, globals: &wgpu::Buffer, shadow: &wgpu::TextureView, cmp: &wgpu::Sampler) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-g0"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(shadow) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(cmp) },
            ],
        })
    }

    fn make_g1(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, draws: &wgpu::Buffer) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-g1"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: draws, offset: 0, size: NonZeroU64::new((DRAW_FLOATS * 4) as u64) }),
            }],
        })
    }

    /// The adapter's name and API (e.g. "NVIDIA GeForce ... (Vulkan)").
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Upload a mesh when it is new or its version changed.
    fn ensure_mesh(&mut self, meshes: &MeshStore, h: rail_render::MeshHandle) -> bool {
        let i = h.0 as usize;
        let version = meshes.version(h);
        if self.meshes.get(i).and_then(|m| m.as_ref()).is_some_and(|m| m.version == version) {
            return true;
        }
        let Some(m) = meshes.get(h) else { return false };
        if m.vertices.is_empty() || m.indices.len() < 3 {
            return false;
        }
        let vbuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("rail-mesh-v"), contents: &pack::bytes(&pack::mesh_vertices(m)), usage: wgpu::BufferUsages::VERTEX });
        let mut idx = Vec::with_capacity(m.indices.len() * 4);
        for x in &m.indices {
            idx.extend_from_slice(&x.to_le_bytes());
        }
        let ibuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("rail-mesh-i"), contents: &idx, usage: wgpu::BufferUsages::INDEX });
        if self.meshes.len() <= i {
            self.meshes.resize_with(i + 1, || None);
        }
        self.meshes[i] = Some(GpuMesh { vbuf, ibuf, count: (m.indices.len() / 3 * 3) as u32, version, bounds: (m.bounds_center, m.bounds_radius) });
        true
    }

    /// The bind group of a texture (uploaded when new or changed), or None.
    fn ensure_texture(&mut self, t: TextureHandle) -> Option<usize> {
        let store = self.store.clone()?;
        // A texture the device cannot hold is drawn plain (no crash).
        let max = self.device.limits().max_texture_dimension_2d;
        let img = store.get(t).filter(|i| i.w > 0 && i.h > 0 && i.w <= max && i.h <= max)?;
        let i = t.0 as usize;
        let version = store.version(t);
        let smp = store.sampler(t);
        let key = (smp.linear, smp.repeat);
        if self.textures.get(i).and_then(|x| x.as_ref()).is_some_and(|x| x.version == version && x.sampler == key) {
            return Some(i);
        }
        let texture = self.device.create_texture_with_data(
            &self.queue,
            &wgpu::TextureDescriptor {
                label: Some("rail-texture"),
                size: wgpu::Extent3d { width: img.w, height: img.h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &pack::rgba_bytes(img),
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = &self.samplers[(key.0 as usize) * 2 + key.1 as usize];
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-texture"),
            layout: &self.g2_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) }],
        });
        if self.textures.len() <= i {
            self.textures.resize_with(i + 1, || None);
        }
        self.textures[i] = Some(GpuTexture { _texture: texture, bind, version, sampler: key });
        Some(i)
    }

    fn texture_bind(&self, t: Option<usize>) -> &wgpu::BindGroup {
        t.and_then(|i| self.textures.get(i)).and_then(|x| x.as_ref()).map_or(&self.white, |x| &x.bind)
    }

    /// Make room for `n` draw entries.
    fn reserve_draws(&mut self, n: usize) {
        if n <= self.draw_cap {
            return;
        }
        let cap = n.next_power_of_two();
        self.draws = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-draws"), size: self.draw_stride * cap as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        self.g1 = Self::make_g1(&self.device, &self.g1_layout, &self.draws);
        self.draw_cap = cap;
    }

    fn reserve_shadow(&mut self, size: u32) {
        // Never bigger than the device allows (Ultra asks for 4096).
        let size = size.clamp(1, self.device.limits().max_texture_dimension_2d);
        if size == self.shadow_size {
            return;
        }
        self._shadow_tex = depth_texture(&self.device, size, size, "rail-shadow-map", true);
        self.shadow_view = self._shadow_tex.create_view(&wgpu::TextureViewDescriptor::default());
        self.shadow_size = size;
        self.g0 = Self::make_g0(&self.device, &self.g0_layout, &self.globals, &self.shadow_view, &self.cmp_sampler);
    }
}

/// Limits to ask for: what nearly every GPU has (downlevel), with the
/// texture sizes this adapter supports (big windows, 4096 shadow maps,
/// large model textures).
fn limits_for(adapter: &wgpu::Adapter) -> wgpu::Limits {
    wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits())
}

/// One mesh to draw: (mesh, draw entry, texture, shadow caster, seen).
struct Item {
    mesh: usize,
    /// Index range drawn (a surface of the mesh, or all of it).
    first: u32,
    count: u32,
    entry: u32,
    tex: Option<usize>,
    /// Normal map.
    ntex: Option<usize>,
    cast: bool,
    seen: bool,
}

/// Start the GPU renderer for up to `max_w × max_h` pixels: the backend and
/// the adapter's name (a `rail_runtime::GpuStarter`).
pub fn start(max_w: usize, max_h: usize) -> Result<(Box<dyn RenderBackend>, String), String> {
    let gpu = WgpuBackend::new(max_w as u32, max_h as u32).map_err(|e| e.to_string())?;
    let name = gpu.adapter_name().to_string();
    Ok((Box::new(gpu), name))
}

impl RenderBackend for WgpuBackend {
    fn info(&self) -> BackendInfo {
        BackendInfo { name: "wgpu", gpu: true, threads: 1 }
    }

    fn resize(&mut self, width: usize, height: usize) {
        self.w = (width as u32).clamp(1, self.max_w);
        self.h = (height as u32).clamp(1, self.max_h);
        self.cpu.set_size(self.w as usize, self.h as usize);
    }

    fn size(&self) -> (usize, usize) {
        (self.w as usize, self.h as usize)
    }

    fn set_textures(&mut self, textures: Option<Arc<TextureStore>>) {
        self.store = textures;
    }

    fn render(&mut self, f: &FrameDesc, meshes: &MeshStore, list: &DrawList) {
        let vp = f.proj * f.view;
        let planes = pack::frustum(&vp);
        let fit = f.shadow.and_then(|s| ShadowFit::new(&f.view, &f.proj, f.light.dir, &s));
        if let Some(fit) = &fit {
            self.reserve_shadow(fit.size as u32);
        }
        let inv = f.view.inverse();
        let (cam_right, cam_up) = (inv.transform_vector(rail_math::Vec3::X).normalize_or_zero(), inv.transform_vector(rail_math::Vec3::Y).normalize_or_zero());
        // 1. Which meshes are drawn (seen and/or casting shadows), their
        //    draw entries, and the quads and points.
        self.draw_data.clear();
        self.imm_data.clear();
        // Entry 0: immediate geometry (unlit, identity).
        pack::draw(&mut self.draw_data, &rail_math::Mat4::IDENTITY, rail_math::Vec3::ONE, rail_render::Shading::Unlit, &rail_render::Surface::PLAIN, false, false);
        let mut items = std::mem::take(&mut self.items);
        let mut two_sided = std::mem::take(&mut self.two_sided_data);
        items.clear();
        two_sided.clear();
        let (mut submitted, mut drawn) = (0u32, 0u32);
        for cmd in list.cmds() {
            match *cmd {
                DrawCmd::Mesh { mesh, model, tint, shading, surface, range } => {
                    if surface.opacity <= 0.0 || !self.ensure_mesh(meshes, mesh) {
                        continue;
                    }
                    let gm = self.meshes[mesh.0 as usize].as_ref().expect("uploaded");
                    let c = model.transform_point(gm.bounds.0);
                    let r = gm.bounds.1 * pack::max_scale(&model);
                    let seen = pack::sphere_visible(&planes, c, r);
                    let cast = surface.cast_shadow && fit.as_ref().is_some_and(|s| {
                        let q = c - s.center;
                        q.dot(s.right).abs() <= s.radius + r && q.dot(s.up).abs() <= s.radius + r && c.dot(s.fwd) + r >= s.start
                    });
                    let span = range.clamp(gm.count as usize);
                    let (first, count) = (span.start as u32, (span.end - span.start) as u32);
                    submitted += count / 3;
                    if count == 0 || (!seen && !cast) {
                        continue;
                    }
                    if seen {
                        drawn += count / 3;
                    }
                    let tex = surface.texture.and_then(|t| self.ensure_texture(t));
                    let ntex = surface.normal_texture.and_then(|t| self.ensure_texture(t));
                    let entry = (self.draw_data.len() / DRAW_FLOATS) as u32;
                    pack::draw(&mut self.draw_data, &model, tint, shading, &surface, tex.is_some(), ntex.is_some());
                    items.push(Item { mesh: mesh.0 as usize, first, count, entry, tex, ntex, cast, seen });
                }
                DrawCmd::Quad { p, color, two_sided: ts } => {
                    if ts {
                        pack::quad(&mut two_sided, p, color);
                    } else {
                        pack::quad(&mut self.imm_data, p, color);
                    }
                }
                DrawCmd::Point { p, size, color } => pack::point(&mut self.imm_data, p, size, color, cam_right, cam_up),
            }
        }
        let one_sided_end = self.imm_data.len() / pack::VERTEX_FLOATS;
        self.imm_data.extend_from_slice(&two_sided);
        let imm_verts = (self.imm_data.len() / pack::VERTEX_FLOATS) as u32;
        // 2. Upload frame data.
        let n_entries = self.draw_data.len() / DRAW_FLOATS;
        self.reserve_draws(n_entries);
        pack::draw_entries(&self.draw_data, self.draw_stride as usize, &mut self.bytes);
        self.queue.write_buffer(&self.draws, 0, &self.bytes);
        pack::globals(&mut self.globals_data, f, fit.as_ref(), self.w, self.h);
        self.bytes.clear();
        pack::bytes_into(&self.globals_data, &mut self.bytes);
        self.queue.write_buffer(&self.globals, 0, &self.bytes);
        if let Some(fit) = &fit {
            let m = fit.matrix();
            self.bytes.clear();
            for c in &m.cols {
                pack::bytes_into(&[c.x, c.y, c.z, c.w], &mut self.bytes);
            }
            self.queue.write_buffer(&self.shadow_globals, 0, &self.bytes);
        }
        let imm_bytes = (self.imm_data.len() * 4) as u64;
        if imm_bytes > self.imm_cap {
            self.imm_cap = imm_bytes.next_power_of_two();
            self.imm = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-immediate"), size: self.imm_cap, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        }
        if imm_bytes > 0 {
            self.bytes.clear();
            pack::bytes_into(&self.imm_data, &mut self.bytes);
            self.queue.write_buffer(&self.imm, 0, &self.bytes);
        }
        // A panorama sky samples its image through group 2.
        let sky_tex = match f.sky.map(|s| s.kind) {
            Some(SkyKind::Panorama(t)) => self.ensure_texture(t),
            _ => None,
        };
        let stride = self.draw_stride as u32;
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rail-frame") });
        // 3. Shadow map.
        if fit.is_some() {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rail-shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.shadow);
            pass.set_bind_group(0, &self.shadow_g0, &[]);
            for it in items.iter().filter(|it| it.cast) {
                let gm = self.meshes[it.mesh].as_ref().expect("uploaded");
                pass.set_bind_group(1, &self.g1, &[it.entry * stride]);
                pass.set_vertex_buffer(0, gm.vbuf.slice(..));
                pass.set_index_buffer(gm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(it.first..it.first + it.count, 0, 0..1);
            }
        }
        // 4. The frame: meshes, quads and points, then the sky behind them.
        {
            let c = f.clear_color;
            let cc = |s: u32| ((c >> s) & 0xff) as f64 / 255.0;
            let color_att = [Some(wgpu::RenderPassColorAttachment {
                view: &self.post.hdr_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: cc(16), g: cc(8), b: cc(0), a: 1.0 }), store: wgpu::StoreOp::Store },
            })];
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rail-main"),
                color_attachments: &color_att,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, self.w as f32, self.h as f32, 0.0, 1.0);
            pass.set_pipeline(&self.main);
            pass.set_bind_group(0, &self.g0, &[]);
            pass.set_bind_group(3, &self.flat_normal, &[]);
            for it in items.iter().filter(|it| it.seen) {
                let gm = self.meshes[it.mesh].as_ref().expect("uploaded");
                pass.set_bind_group(1, &self.g1, &[it.entry * stride]);
                pass.set_bind_group(2, self.texture_bind(it.tex), &[]);
                pass.set_bind_group(3, if it.ntex.is_some() { self.texture_bind(it.ntex) } else { &self.flat_normal }, &[]);
                pass.set_vertex_buffer(0, gm.vbuf.slice(..));
                pass.set_index_buffer(gm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(it.first..it.first + it.count, 0, 0..1);
            }
            if imm_verts > 0 {
                pass.set_bind_group(1, &self.g1, &[0]);
                pass.set_bind_group(2, &self.white, &[]);
                pass.set_bind_group(3, &self.flat_normal, &[]);
                pass.set_vertex_buffer(0, self.imm.slice(..imm_bytes));
                let one = one_sided_end as u32;
                if one > 0 {
                    pass.draw(0..one, 0..1);
                }
                if imm_verts > one {
                    pass.set_pipeline(&self.two_sided);
                    pass.draw(one..imm_verts, 0..1);
                }
            }
            if f.sky.is_some() {
                pass.set_pipeline(&self.sky);
                pass.set_bind_group(1, &self.g1, &[0]);
                pass.set_bind_group(2, self.texture_bind(sky_tex), &[]);
                pass.set_bind_group(3, &self.flat_normal, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        // 4b. From the HDR image to the frame's image: AO, bloom, tone
        // mapping, FXAA.
        self.post.run(&self.queue, &mut enc, &self.color_view, &f.look, &f.proj, self.w, self.h);
        // 5. Read back into the CPU image, unless the GPU shows the frame
        // in the window itself (then only for screenshots: `read_pixels`).
        let read = self.direct.is_none();
        if read {
            self.copy_color(&mut enc);
        }
        self.queue.submit(Some(enc.finish()));
        if read {
            self.read_back();
        }
        self.stats = BackendStats { draws: items.iter().filter(|i| i.seen).count() as u32, tris_submitted: submitted, tris_drawn: drawn };
        self.items = items;
        self.two_sided_data = two_sided;
    }

    fn render_2d(&mut self, frame: &Frame2D, textures: &TextureStore, list: &SpriteList) {
        draw_sprites(&mut self.cpu, frame, textures, list);
    }

    fn read_pixels(&mut self, out: &mut [u32], width: usize, height: usize) -> bool {
        if out.len() < width * height || self.xmap.len() < width {
            return false;
        }
        if self.direct.is_some() {
            // Frames are not read back each time: read this one now.
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("rail-capture") });
            self.copy_color(&mut enc);
            self.queue.submit(Some(enc.finish()));
            self.read_back();
        }
        self.cpu.blit_scaled(out, width, height, &mut self.xmap);
        true
    }

    fn stats(&self) -> BackendStats {
        self.stats
    }

    fn presents(&self) -> bool {
        self.direct.is_some()
    }

    fn draws_2d(&self) -> bool {
        self.direct.is_some()
    }

    fn set_2d(&mut self, list: &rail_render::Draw2DList) {
        self.set_quads(list);
    }

    fn set_layer(&mut self, px: &[u32], w: usize, h: usize, rows: (usize, usize), empty: bool) {
        self.upload_layer(px, w, h, rows, empty);
    }

    fn present(&mut self, win_w: usize, win_h: usize, out_w: usize, out_h: usize) -> bool {
        self.present_frame(win_w, win_h, out_w, out_h)
    }

    fn present_wait_ms(&self) -> f32 {
        self.direct.as_ref().map_or(0.0, |d| d.wait_ms)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

impl WgpuBackend {
    /// Record copying the frame's image into the read-back buffer.
    fn copy_color(&self, enc: &mut wgpu::CommandEncoder) {
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &self.color, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &self.readback, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.padded_row), rows_per_image: Some(self.h) } },
            wgpu::Extent3d { width: self.w, height: self.h, depth_or_array_layers: 1 },
        );
    }

    /// Wait for the copy (`copy_color`, submitted) and fill the CPU image.
    fn read_back(&mut self) {
        let done = self.mapped.clone();
        done.store(false, Ordering::Release);
        let flag = done.clone();
        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |r| flag.store(r.is_ok(), Ordering::Release));
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        if done.load(Ordering::Acquire) {
            if let Ok(view) = slice.get_mapped_range() {
                let data: &[u8] = &view;
                let w = self.w as usize;
                let mut band = lock_band(&self.cpu.bands()[0]);
                for y in 0..self.h as usize {
                    let row = &data[y * self.padded_row as usize..][..w * 4];
                    let dst = &mut band.color[y * w..(y + 1) * w];
                    for (d, px) in dst.iter_mut().zip(row.chunks_exact(4)) {
                        *d = (px[0] as u32) << 16 | (px[1] as u32) << 8 | px[2] as u32;
                    }
                }
            }
            self.readback.unmap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_runs_ready_and_pending_futures() {
        assert_eq!(block_on(async { 7 }), 7);
        struct YieldOnce(bool);
        impl Future for YieldOnce {
            type Output = u8;
            fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u8> {
                if self.0 {
                    Poll::Ready(3)
                } else {
                    self.0 = true;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            }
        }
        assert_eq!(block_on(YieldOnce(false)), 3);
    }
}
