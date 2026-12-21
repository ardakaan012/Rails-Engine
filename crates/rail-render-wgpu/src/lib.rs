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
    view: wgpu::TextureView,
    bind: wgpu::BindGroup,
    version: u32,
    sampler: (bool, bool),
    /// Which upload this is (material bind groups name it, so they are
    /// made again when the texture is).
    upload: u64,
}

/// A material's textures in group 3: (texture slot, upload) of the normal,
/// metallic-roughness, occlusion and emission textures.
type MatKey = [Option<(usize, u64)>; 4];

/// The prefiltered reflection cube of the sky (see rail_render::reflection).
struct EnvCube {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    /// What it shows (None: not made yet).
    key: Option<rail_render::reflection::ReflectionKey>,
    texels: Vec<rail_math::Vec3>,
    bytes: Vec<u8>,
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
    /// Decals projected onto what is drawn (after the meshes, reading depth).
    decal: wgpu::RenderPipeline,
    decal_depth: wgpu::BindGroup,
    /// This frame's decals: (draw entry, texture).
    decal_items: Vec<(u32, Option<usize>)>,
    /// Volumetric fog: light shafts drawn small, then added onto the frame.
    volume: wgpu::RenderPipeline,
    volume_add: wgpu::RenderPipeline,
    _volume_tex: wgpu::Texture,
    volume_view: wgpu::TextureView,
    volume_bind: wgpu::BindGroup,
    shadow: wgpu::RenderPipeline,
    /// Spot lights' shadow maps: a perspective depth pass per light.
    spot_shadow: wgpu::RenderPipeline,
    /// The same for cut-out casters (double-sided, textured).
    shadow_cut: wgpu::RenderPipeline,
    spot_shadow_cut: wgpu::RenderPipeline,
    spot_globals: Vec<wgpu::Buffer>,
    spot_g0: Vec<wgpu::BindGroup>,
    _spot_tex: wgpu::Texture,
    /// One view per layer (drawn into) and the whole array (sampled).
    spot_layers: Vec<wgpu::TextureView>,
    spot_array: wgpu::TextureView,
    g0_layout: wgpu::BindGroupLayout,
    g1_layout: wgpu::BindGroupLayout,
    g2_layout: wgpu::BindGroupLayout,
    /// Group 3: a material's normal, metallic-roughness, occlusion and
    /// emission textures.
    g3_layout: wgpu::BindGroupLayout,
    /// Material bind groups made so far (dropped when there are too many).
    mat_binds: Vec<(MatKey, wgpu::BindGroup)>,
    uploads: u64,
    white_view: wgpu::TextureView,
    flat_view: wgpu::TextureView,
    env: EnvCube,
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
    /// No material textures: a flat normal map, white for the others.
    flat_normal: wgpu::BindGroup,
    _flat_normal_tex: wgpu::Texture,
    /// Kept for tangents made at upload.
    tangent_scratch: rail_render::Mesh,
    /// HDR image, AO, bloom, tone mapping, FXAA (see `post`).
    post: post::Post,
    textures: Vec<Option<GpuTexture>>,
    store: Option<Arc<TextureStore>>,
    meshes: Vec<Option<GpuMesh>>,
    imm: wgpu::Buffer,
    /// Per-copy model and normal matrices (instanced drawing: many copies
    /// of one mesh with one surface, a MultiMesh's, in one draw call).
    inst: wgpu::Buffer,
    inst_cap: u64,
    inst_data: Vec<f32>,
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
    /// Scratch for the shadow passes' globals (no allocation per frame).
    shadow_floats: Vec<f32>,
    /// The order the draw list's commands are taken in (reused).
    draw_order: Vec<u32>,
    items: Vec<Item>,
    globals_data: Vec<f32>,
    bytes: Vec<u8>,
    /// Set by the read-back's callback.
    mapped: Arc<AtomicBool>,
    /// Frames drawn (film grain moves).
    frames: u32,
}

/// The volumetric fog's image is this many times smaller (VOL_SCALE in
/// the shader).
const VOL_SCALE: u32 = 4;

/// The shadow passes' globals: the light's view-projection and the wind.
const SHADOW_GLOBALS_BYTES: u64 = 80;

/// Size of each spot light's shadow map.
const SPOT_SHADOW_SIZE: u32 = 1024;

/// The faces of an omni light's shadow cube, in the shader's order
/// (+X, -X, +Y, -Y, +Z, -Z): the direction each looks and its up.
pub const CUBE_FACES: [(rail_math::Vec3, rail_math::Vec3); 6] = {
    use rail_math::Vec3;
    [
        (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
        (Vec3::new(-1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
        (Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)),
        (Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)),
        (Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 1.0, 0.0)),
        (Vec3::new(0.0, 0.0, -1.0), Vec3::new(0.0, 1.0, 0.0)),
    ]
};

/// The shadow maps of the shadow-casting omni and spot lights (the
/// nearest to the eye first, at most MAX_SPOT_SHADOWS maps; an omni light
/// takes six in a row, one per cube face): each map's light (its index in
/// the frame's list) and view-projection (perspective, depth 0..1).
pub fn spot_shadow_slots(lights: &[rail_render::LocalLight], eye: rail_math::Vec3) -> Vec<(usize, rail_math::Mat4)> {
    use rail_math::{Mat4, Vec3};
    let mut v: Vec<(usize, f32)> = lights.iter().enumerate().filter(|(_, l)| l.shadow && l.range > 0.0).map(|(i, l)| (i, (l.pos - eye).length_sq())).collect();
    v.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut out = Vec::new();
    for (i, _) in v {
        let l = &lights[i];
        let near = (l.range * 0.01).clamp(0.02, 0.2);
        if l.is_spot() {
            if out.len() >= rail_render::MAX_SPOT_SHADOWS {
                continue;
            }
            let fov = (l.cos_outer.clamp(-1.0, 1.0).acos() * 2.0 + 0.1).min(3.0);
            let up = if l.dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
            out.push((i, Mat4::perspective_rh(fov, 1.0, near, l.range) * Mat4::look_at_rh(l.pos, l.pos + l.dir, up)));
        } else {
            if out.len() + 6 > rail_render::MAX_SPOT_SHADOWS {
                continue;
            }
            // A little wider than 90° so the faces overlap (no seams).
            let proj = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2 + 0.06, 1.0, near, l.range);
            for (dir, up) in CUBE_FACES {
                out.push((i, proj * Mat4::look_at_rh(l.pos, l.pos + dir, up)));
            }
        }
    }
    out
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false },
                    count: None,
                },
                // The sky's prefiltered reflection cube.
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::Cube, multisampled: false },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 5, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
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
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        // (Binding 2 is the decal pipeline's depth in its own group 3.)
        let g3_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rail-g3"),
            entries: &[
                tex_entry(0),
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                tex_entry(3),
                tex_entry(4),
                tex_entry(5),
            ],
        });
        let shadow_g0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("rail-shadow-g0"), entries: &[uniform_entry(0, false, SHADOW_GLOBALS_BYTES)] });
        let main_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-main"), bind_group_layouts: &[Some(&g0_layout), Some(&g1_layout), Some(&g2_layout), Some(&g3_layout)], immediate_size: 0 });
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-shadow"), bind_group_layouts: &[Some(&shadow_g0_layout), Some(&g1_layout)], immediate_size: 0 });

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rail-main"), source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()) });
        let shadow_module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("rail-shadow"), source: wgpu::ShaderSource::Wgsl(include_str!("shadow.wgsl").into()) });
        let attrs = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 12, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 24, shader_location: 2 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 36, shader_location: 3 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 44, shader_location: 11 },
        ];
        // Per copy: the model matrix (4 columns) and the normal matrix (3).
        let inst_attrs: [wgpu::VertexAttribute; 7] = std::array::from_fn(|k| wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: (k * 16) as u64, shader_location: 4 + k as u32 });
        let inst_layout = wgpu::VertexBufferLayout { array_stride: INSTANCE_BYTES, step_mode: wgpu::VertexStepMode::Instance, attributes: &inst_attrs };
        let buffers = [Some(wgpu::VertexBufferLayout { array_stride: VERTEX_BYTES, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attrs }), Some(inst_layout.clone())];
        let pos_only = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: 0 }];
        let inst_model = wgpu::VertexBufferLayout { array_stride: INSTANCE_BYTES, step_mode: wgpu::VertexStepMode::Instance, attributes: &inst_attrs[..4] };
        let shadow_buffers = [Some(wgpu::VertexBufferLayout { array_stride: VERTEX_BYTES, step_mode: wgpu::VertexStepMode::Vertex, attributes: &pos_only }), Some(inst_model)];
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
        // Decals: a box around each, drawn from inside (front faces culled,
        // so it works with the camera in it too), blended over the frame.
        let decal_g3_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rail-decal-depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
                count: None,
            }],
        });
        let decal_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-decal"), bind_group_layouts: &[Some(&g0_layout), Some(&g1_layout), Some(&g2_layout), Some(&decal_g3_layout)], immediate_size: 0 });
        let blend_targets = [Some(wgpu::ColorTargetState { format: post::HDR_FORMAT, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::ALL })];
        let decal = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rail-decal"),
            layout: Some(&decal_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_decal"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState { front_face: wgpu::FrontFace::Ccw, cull_mode: Some(wgpu::Face::Front), ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_decal"), compilation_options: Default::default(), targets: &blend_targets }),
            multiview_mask: None,
            cache: None,
        });
        // Volumetric fog (light shafts): a small image, added onto the frame.
        let vol_targets = [Some(wgpu::ColorTargetState { format: post::HDR_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })];
        let volume = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rail-volume"),
            layout: Some(&decal_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_sky"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_volume"), compilation_options: Default::default(), targets: &vol_targets }),
            multiview_mask: None,
            cache: None,
        });
        let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        let add_targets = [Some(wgpu::ColorTargetState { format: post::HDR_FORMAT, blend: Some(wgpu::BlendState { color: add, alpha: add }), write_mask: wgpu::ColorWrites::COLOR })];
        let volume_add = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rail-volume-add"),
            layout: Some(&decal_layout),
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs_sky"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some("fs_volume_add"), compilation_options: Default::default(), targets: &add_targets }),
            multiview_mask: None,
            cache: None,
        });
        // Shadow passes: depth only, both sides, slope-scaled bias as the
        // software renderer's shadow map (surfaces steep to the light don't
        // shadow themselves in stripes). Cut-out casters also take their uv
        // and color texture (group 2) and drop see-through texels.
        let shadow_cut_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("rail-shadow-cut"), bind_group_layouts: &[Some(&shadow_g0_layout), Some(&g1_layout), Some(&g2_layout)], immediate_size: 0 });
        let pos_uv = [pos_only[0], wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 36, shader_location: 3 }];
        let cut_buffers = [Some(wgpu::VertexBufferLayout { array_stride: VERTEX_BYTES, step_mode: wgpu::VertexStepMode::Vertex, attributes: &pos_uv }), Some(wgpu::VertexBufferLayout { array_stride: INSTANCE_BYTES, step_mode: wgpu::VertexStepMode::Instance, attributes: &inst_attrs[..4] })];
        let shadow_pipe = |label: &str, entry: &str, cut: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(if cut { &shadow_cut_layout } else { &shadow_layout }),
                vertex: wgpu::VertexState { module: &shadow_module, entry_point: Some(entry), compilation_options: Default::default(), buffers: if cut { &cut_buffers } else { &shadow_buffers } },
                primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: wgpu::DepthBiasState { constant: 0, slope_scale: rail_raster::shadow::SLOPE_SCALE, clamp: 0.02 },
                }),
                multisample: wgpu::MultisampleState::default(),
                fragment: cut.then(|| wgpu::FragmentState { module: &shadow_module, entry_point: Some("fs_shadow_cut"), compilation_options: Default::default(), targets: &[] }),
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow = shadow_pipe("rail-shadow", "vs_shadow", false);
        let spot_shadow = shadow_pipe("rail-spot-shadow", "vs_spot_shadow", false);
        let shadow_cut = shadow_pipe("rail-shadow-cut", "vs_shadow_cut", true);
        let spot_shadow_cut = shadow_pipe("rail-spot-shadow-cut", "vs_spot_shadow_cut", true);

        let globals = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-globals"), size: (GLOBALS_FLOATS * 4) as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let shadow_globals = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-shadow-globals"), size: SHADOW_GLOBALS_BYTES, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let shadow_g0 = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rail-shadow-g0"), layout: &shadow_g0_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: shadow_globals.as_entire_binding() }] });
        let spot_globals: Vec<wgpu::Buffer> = (0..rail_render::MAX_SPOT_SHADOWS).map(|_| device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-spot-globals"), size: SHADOW_GLOBALS_BYTES, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })).collect();
        let spot_g0: Vec<wgpu::BindGroup> = spot_globals.iter().map(|b| device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rail-spot-g0"), layout: &shadow_g0_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: b.as_entire_binding() }] })).collect();
        let spot_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rail-spot-shadow-maps"),
            size: wgpu::Extent3d { width: SPOT_SHADOW_SIZE, height: SPOT_SHADOW_SIZE, depth_or_array_layers: rail_render::MAX_SPOT_SHADOWS as u32 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let spot_layers: Vec<wgpu::TextureView> = (0..rail_render::MAX_SPOT_SHADOWS as u32)
            .map(|i| spot_tex.create_view(&wgpu::TextureViewDescriptor { label: Some("rail-spot-layer"), dimension: Some(wgpu::TextureViewDimension::D2), base_array_layer: i, array_layer_count: Some(1), ..Default::default() }))
            .collect();
        let spot_array = spot_tex.create_view(&wgpu::TextureViewDescriptor { label: Some("rail-spot-array"), dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        let sampler = |linear: bool, repeat: bool| {
            let filter = if linear { wgpu::FilterMode::Linear } else { wgpu::FilterMode::Nearest };
            let address = if repeat { wgpu::AddressMode::Repeat } else { wgpu::AddressMode::ClampToEdge };
            // Smooth textures have mip levels (no shimmer far away) and are
            // sharp at grazing angles (anisotropic); pixel art has neither.
            let (mipmap_filter, anisotropy_clamp) = if linear { (wgpu::MipmapFilterMode::Linear, 8) } else { (wgpu::MipmapFilterMode::Nearest, 1) };
            device.create_sampler(&wgpu::SamplerDescriptor { label: Some("rail-sampler"), address_mode_u: address, address_mode_v: address, address_mode_w: address, mag_filter: filter, min_filter: filter, mipmap_filter, anisotropy_clamp, ..Default::default() })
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
        let flat_normal = Self::make_g3(&device, &g3_layout, [&flat_view, &white_view, &white_view, &white_view], &samplers[1]);
        let env = EnvCube::new(&device);
        let shadow_size = 1024;
        let shadow_tex = depth_texture(&device, shadow_size, shadow_size, "rail-shadow-map", true);
        let shadow_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let g0 = Self::make_g0(&device, &g0_layout, &globals, &shadow_view, &spot_array, &cmp_sampler, &env);
        let align = device.limits().min_uniform_buffer_offset_alignment as u64;
        let draw_stride = ((DRAW_FLOATS * 4) as u64).div_ceil(align.max(1)) * align.max(1);
        let draw_cap = 1024;
        let draws = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-draws"), size: draw_stride * draw_cap as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let g1 = Self::make_g1(&device, &g1_layout, &draws);
        let imm_cap = 64 * 1024;
        let imm = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-immediate"), size: imm_cap, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let inst_cap = INSTANCE_BYTES * 1024;
        let inst = device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-instances"), size: inst_cap, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });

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
        let decal_depth = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("rail-decal-depth"), layout: &decal_g3_layout, entries: &[wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&depth_view) }] });
        let volume_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rail-volume"),
            size: wgpu::Extent3d { width: max_w.div_ceil(VOL_SCALE).max(1), height: max_h.div_ceil(VOL_SCALE).max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: post::HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let volume_view = volume_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let volume_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-volume"),
            layout: &g2_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&volume_view) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&samplers[2]) }],
        });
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
            decal,
            decal_depth,
            decal_items: Vec::new(),
            volume,
            volume_add,
            _volume_tex: volume_tex,
            volume_view,
            volume_bind,
            shadow,
            spot_shadow,
            shadow_cut,
            spot_shadow_cut,
            spot_globals,
            spot_g0,
            _spot_tex: spot_tex,
            spot_layers,
            spot_array,
            g0_layout,
            g1_layout,
            g2_layout,
            g3_layout,
            mat_binds: Vec::new(),
            uploads: 0,
            white_view,
            flat_view,
            env,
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
            tangent_scratch: rail_render::Mesh::new(),
            post,
            textures: Vec::new(),
            store: None,
            meshes: Vec::new(),
            imm,
            inst,
            inst_cap,
            inst_data: Vec::new(),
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
            shadow_floats: Vec::with_capacity(20),
            draw_order: Vec::new(),
            items: Vec::new(),
            globals_data: Vec::with_capacity(GLOBALS_FLOATS),
            bytes: Vec::new(),
            mapped: Arc::new(AtomicBool::new(false)),
            frames: 0,
        })
    }

    fn make_g0(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, globals: &wgpu::Buffer, shadow: &wgpu::TextureView, spots: &wgpu::TextureView, cmp: &wgpu::Sampler, env: &EnvCube) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-g0"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(shadow) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(cmp) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(spots) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&env.view) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(&env.sampler) },
            ],
        })
    }

    /// Group 3 with these textures (normal, metallic-roughness, occlusion,
    /// emission) and sampler.
    fn make_g3(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, views: [&wgpu::TextureView; 4], sampler: &wgpu::Sampler) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rail-material"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(views[0]) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(views[1]) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(views[2]) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(views[3]) },
            ],
        })
    }

    /// The material bind group of these uploaded textures (made once),
    /// or None for "no material textures".
    fn material_bind(&mut self, slots: [Option<usize>; 4]) -> Option<usize> {
        if slots.iter().all(|s| s.is_none()) {
            return None;
        }
        let key: MatKey = slots.map(|s| s.and_then(|i| self.textures.get(i).and_then(|t| t.as_ref()).map(|t| (i, t.upload))));
        if let Some(k) = self.mat_binds.iter().position(|m| m.0 == key) {
            return Some(k);
        }
        let view = |k: usize, fallback: &'_ wgpu::TextureView| -> wgpu::TextureView {
            match key[k].and_then(|(i, _)| self.textures[i].as_ref()) {
                Some(t) => t.view.clone(),
                None => fallback.clone(),
            }
        };
        let views = [view(0, &self.flat_view), view(1, &self.white_view), view(2, &self.white_view), view(3, &self.white_view)];
        // The sampler of the first texture there is.
        let smp = key.iter().flatten().next().and_then(|(i, _)| self.textures[*i].as_ref()).map_or((true, true), |t| t.sampler);
        let sampler = &self.samplers[(smp.0 as usize) * 2 + smp.1 as usize];
        let bind = Self::make_g3(&self.device, &self.g3_layout, [&views[0], &views[1], &views[2], &views[3]], sampler);
        self.mat_binds.push((key, bind));
        Some(self.mat_binds.len() - 1)
    }

    /// Make the sky's reflection cube again when the sky changed.
    fn update_env(&mut self, f: &FrameDesc) {
        let pano = match f.sky.map(|s| s.kind) {
            Some(SkyKind::Panorama(t)) => self.store.as_ref().map_or(0, |s| s.version(t) as u64 + 1),
            _ => 0,
        };
        let key = rail_render::reflection::ReflectionKey { sky: f.sky, sun_dir: f.light.dir, filmic: f.look.filmic, panorama_version: pano };
        if self.env.key == Some(key) {
            return;
        }
        self.env.key = Some(key);
        let Some(sky) = f.sky else { return };
        let store = self.store.clone();
        let img = match sky.kind {
            SkyKind::Panorama(t) => store.as_ref().and_then(|s| s.get(t)),
            _ => None,
        };
        rail_render::reflection::make_cube(&sky, f.light.dir, f.look.filmic, img, &mut self.env.texels);
        let mut at = 0;
        for m in 0..rail_render::reflection::MIPS {
            let size = (rail_render::reflection::SIZE >> m).max(1);
            let n = size * size * 6;
            self.env.bytes.clear();
            for c in &self.env.texels[at..at + n] {
                for v in [c.x, c.y, c.z, 1.0] {
                    self.env.bytes.extend_from_slice(&pack::f16_bits(v.min(60000.0)).to_le_bytes());
                }
            }
            at += n;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &self.env._texture, mip_level: m as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &self.env.bytes,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size as u32 * 8), rows_per_image: Some(size as u32) },
                wgpu::Extent3d { width: size as u32, height: size as u32, depth_or_array_layers: 6 },
            );
        }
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
        let vbuf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("rail-mesh-v"), contents: &pack::bytes(&pack::mesh_vertices(m, &mut self.tangent_scratch)), usage: wgpu::BufferUsages::VERTEX });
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
        // Smooth (linear) textures get their mip levels.
        let levels = if key.0 { pack::mip_chain(img) } else { vec![pack::rgba_bytes(img)] };
        let data: Vec<u8> = levels.concat();
        let texture = self.device.create_texture_with_data(
            &self.queue,
            &wgpu::TextureDescriptor {
                label: Some("rail-texture"),
                size: wgpu::Extent3d { width: img.w, height: img.h, depth_or_array_layers: 1 },
                mip_level_count: levels.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &data,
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
        self.uploads += 1;
        self.textures[i] = Some(GpuTexture { _texture: texture, view, bind, version, sampler: key, upload: self.uploads });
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
        self.g0 = Self::make_g0(&self.device, &self.g0_layout, &self.globals, &self.shadow_view, &self.spot_array, &self.cmp_sampler, &self.env);
    }
}

impl EnvCube {
    fn new(device: &wgpu::Device) -> EnvCube {
        let size = rail_render::reflection::SIZE as u32;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rail-env"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 6 },
            mip_level_count: rail_render::reflection::MIPS as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::Cube),
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor { label: Some("rail-env"), dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rail-env"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        EnvCube { _texture: texture, view, sampler, key: None, texels: Vec::new(), bytes: Vec::new() }
    }
}

/// Limits to ask for: what nearly every GPU has (downlevel), with the
/// texture sizes this adapter supports (big windows, 4096 shadow maps,
/// large model textures).
fn limits_for(adapter: &wgpu::Adapter) -> wgpu::Limits {
    wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits())
}

/// Bytes per copy in the instance buffer: 7 vec4 (model, normal matrix).
const INSTANCE_BYTES: u64 = 7 * 16;

/// One mesh to draw (one or more copies): (mesh, draw entry, texture,
/// shadow caster, seen).
struct Item {
    mesh: usize,
    /// Its copies in the instance buffer.
    inst_first: u32,
    inst_count: u32,
    /// Index range drawn (a surface of the mesh, or all of it).
    first: u32,
    count: u32,
    entry: u32,
    tex: Option<usize>,
    /// Material textures (index into `mat_binds`; None: none).
    mat: Option<usize>,
    cast: bool,
    seen: bool,
    /// Bit i: casts into omni/spot shadow map i.
    spots: u16,
    /// Double-sided (no back-face culling).
    two: bool,
    /// Its color texture's see-through texels cast no shadow.
    cut: bool,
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
    fn set_vsync(&mut self, on: bool) {
        self.set_present_vsync(on);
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
        let spots = spot_shadow_slots(f.local_lights.as_slice(), inv.transform_point(rail_math::Vec3::ZERO));
        let (cam_right, cam_up) = (inv.transform_vector(rail_math::Vec3::X).normalize_or_zero(), inv.transform_vector(rail_math::Vec3::Y).normalize_or_zero());
        // 1. Which meshes are drawn (seen and/or casting shadows), their
        //    draw entries, and the quads and points.
        self.draw_data.clear();
        self.imm_data.clear();
        // Entry 0: immediate geometry (unlit, identity).
        pack::draw(&mut self.draw_data, &rail_math::Mat4::IDENTITY, rail_math::Vec3::ONE, rail_render::Shading::Unlit, &rail_render::Surface::PLAIN, pack::DrawMaps::default());
        // Too many material bind groups (textures changed often): start over.
        if self.mat_binds.len() > 1024 {
            self.mat_binds.clear();
        }
        self.update_env(f);
        let mut items = std::mem::take(&mut self.items);
        let mut two_sided = std::mem::take(&mut self.two_sided_data);
        let mut decals = std::mem::take(&mut self.decal_items);
        decals.clear();
        items.clear();
        two_sided.clear();
        // Copy 0: the identity (immediate geometry).
        self.inst_data.clear();
        pack::instance(&mut self.inst_data, &rail_math::Mat4::IDENTITY);
        // The last mesh draw: a next one alike (same mesh, part, color,
        // shading, surface, and seen / shadow use) is one more copy of it.
        let mut last: Option<(rail_render::MeshHandle, rail_render::IndexRange, rail_math::Vec3, rail_render::Shading, rail_render::Surface)> = None;
        let (mut submitted, mut drawn) = (0u32, 0u32);
        // Opaque meshes go sorted by mesh, part and texture, so the copies of
        // the same prop anywhere in the scene become one instanced draw (a
        // level built from prefabs: every tree of a kind, every fence
        // piece). See-through ones keep their order, after them.
        let cmds = list.cmds();
        let mut order = std::mem::take(&mut self.draw_order);
        order.clear();
        order.extend(0..cmds.len() as u32);
        order.sort_unstable_by_key(|&i| match cmds[i as usize] {
            DrawCmd::Mesh { mesh, range, shading, surface, .. } if surface.opacity >= 1.0 && shading != rail_render::Shading::Decal => (0u8, mesh.0, range.first, surface.texture.map_or(u32::MAX, |t| t.0), i),
            _ => (1u8, 0, 0, 0, i),
        });
        for &ci in &order {
            match cmds[ci as usize] {
                DrawCmd::Mesh { model, tint, shading: rail_render::Shading::Decal, surface, .. } => {
                    // Projected: a box as deep as the card's shorter side.
                    if surface.opacity <= 0.0 {
                        continue;
                    }
                    let (sx, sy) = (model.cols[0].xyz().length(), model.cols[1].xyz().length());
                    let depth = sx.min(sy).clamp(0.2, 2.0);
                    let zl = model.cols[2].xyz().length().max(1e-6);
                    let boxm = model * rail_math::Mat4::scale(rail_math::Vec3::new(1.0, 1.0, depth / zl));
                    let c = boxm.transform_point(rail_math::Vec3::ZERO);
                    if !pack::sphere_visible(&planes, c, pack::max_scale(&boxm)) {
                        continue;
                    }
                    let tex = surface.texture.and_then(|t| self.ensure_texture(t));
                    let entry = (self.draw_data.len() / DRAW_FLOATS) as u32;
                    pack::decal(&mut self.draw_data, &boxm, &vp, tint, &surface, tex.is_some());
                    decals.push((entry, tex));
                }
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
                    let mut spot_mask = 0u16;
                    if surface.cast_shadow {
                        for (k, (li, _)) in spots.iter().enumerate() {
                            let l = &f.local_lights.as_slice()[*li];
                            if (c - l.pos).length() <= l.range + r {
                                spot_mask |= 1 << k;
                            }
                        }
                    }
                    let span = range.clamp(gm.count as usize);
                    let (first, count) = (span.start as u32, (span.end - span.start) as u32);
                    submitted += count / 3;
                    if count == 0 || (!seen && !cast && spot_mask == 0) {
                        continue;
                    }
                    if seen {
                        drawn += count / 3;
                    }
                    let key = (mesh, range, tint, shading, surface);
                    let inst = (self.inst_data.len() / pack::INSTANCE_FLOATS) as u32;
                    if let Some(prev) = items.last_mut().filter(|p| last == Some(key) && p.seen == seen && p.cast == cast && p.spots == spot_mask && p.inst_first + p.inst_count == inst) {
                        prev.inst_count += 1;
                        pack::instance(&mut self.inst_data, &model);
                        continue;
                    }
                    last = Some(key);
                    let tex = surface.texture.and_then(|t| self.ensure_texture(t));
                    let slots = [surface.normal_texture, surface.metal_rough_texture, surface.occlusion_texture, surface.emission_texture].map(|t| t.and_then(|t| self.ensure_texture(t)));
                    let mat = self.material_bind(slots);
                    let maps = pack::DrawMaps { albedo: tex.is_some(), normal: slots[0].is_some(), metal_rough: slots[1].is_some(), occlusion: slots[2].is_some(), emission: slots[3].is_some() };
                    let entry = (self.draw_data.len() / DRAW_FLOATS) as u32;
                    pack::draw(&mut self.draw_data, &model, tint, shading, &surface, maps);
                    pack::instance(&mut self.inst_data, &model);
                    let two = surface.double_sided;
                    let cut = two && tex.is_some();
                    items.push(Item { mesh: mesh.0 as usize, inst_first: inst, inst_count: 1, first, count, entry, tex, mat, cast, seen, spots: spot_mask, two, cut });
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
        pack::globals(&mut self.globals_data, f, fit.as_ref(), &spots, self.w, self.h);
        // local_count.y: the reflection cube shows the sky.
        self.globals_data[pack::GLOBALS_ENV_ON] = if f.sky.is_some() { 1.0 } else { 0.0 };
        self.bytes.clear();
        pack::bytes_into(&self.globals_data, &mut self.bytes);
        self.queue.write_buffer(&self.globals, 0, &self.bytes);
        if let Some(fit) = &fit {
            pack::shadow_globals(&mut self.shadow_floats, &fit.matrix(), f);
            self.bytes.clear();
            pack::bytes_into(&self.shadow_floats, &mut self.bytes);
            self.queue.write_buffer(&self.shadow_globals, 0, &self.bytes);
        }
        let inst_bytes = (self.inst_data.len() * 4) as u64;
        if inst_bytes > self.inst_cap {
            self.inst_cap = inst_bytes.next_power_of_two();
            self.inst = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("rail-instances"), size: self.inst_cap, usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        }
        self.bytes.clear();
        pack::bytes_into(&self.inst_data, &mut self.bytes);
        self.queue.write_buffer(&self.inst, 0, &self.bytes);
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
            pass.set_bind_group(0, &self.shadow_g0, &[]);
            let mut cut = None;
            for it in items.iter().filter(|it| it.cast) {
                let gm = self.meshes[it.mesh].as_ref().expect("uploaded");
                if cut != Some(it.cut) {
                    cut = Some(it.cut);
                    pass.set_pipeline(if it.cut { &self.shadow_cut } else { &self.shadow });
                }
                if it.cut {
                    pass.set_bind_group(2, self.texture_bind(it.tex), &[]);
                }
                pass.set_bind_group(1, &self.g1, &[it.entry * stride]);
                pass.set_vertex_buffer(0, gm.vbuf.slice(..));
                pass.set_vertex_buffer(1, self.inst.slice(..));
                pass.set_index_buffer(gm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(it.first..it.first + it.count, 0, it.inst_first..it.inst_first + it.inst_count);
            }
        }
        // 3b. Spot lights' shadow maps.
        for (k, (_, m)) in spots.iter().enumerate() {
            pack::shadow_globals(&mut self.shadow_floats, m, f);
            self.bytes.clear();
            pack::bytes_into(&self.shadow_floats, &mut self.bytes);
            self.queue.write_buffer(&self.spot_globals[k], 0, &self.bytes);
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rail-spot-shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.spot_layers[k],
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &self.spot_g0[k], &[]);
            let mut cut = None;
            for it in items.iter().filter(|it| it.spots & (1 << k) != 0) {
                let gm = self.meshes[it.mesh].as_ref().expect("uploaded");
                if cut != Some(it.cut) {
                    cut = Some(it.cut);
                    pass.set_pipeline(if it.cut { &self.spot_shadow_cut } else { &self.spot_shadow });
                }
                if it.cut {
                    pass.set_bind_group(2, self.texture_bind(it.tex), &[]);
                }
                pass.set_bind_group(1, &self.g1, &[it.entry * stride]);
                pass.set_vertex_buffer(0, gm.vbuf.slice(..));
                pass.set_vertex_buffer(1, self.inst.slice(..));
                pass.set_index_buffer(gm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(it.first..it.first + it.count, 0, it.inst_first..it.inst_first + it.inst_count);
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
            let mut two = false;
            for it in items.iter().filter(|it| it.seen) {
                let gm = self.meshes[it.mesh].as_ref().expect("uploaded");
                if two != it.two {
                    two = it.two;
                    pass.set_pipeline(if two { &self.two_sided } else { &self.main });
                }
                pass.set_bind_group(1, &self.g1, &[it.entry * stride]);
                pass.set_bind_group(2, self.texture_bind(it.tex), &[]);
                pass.set_bind_group(3, it.mat.and_then(|k| self.mat_binds.get(k)).map_or(&self.flat_normal, |m| &m.1), &[]);
                pass.set_vertex_buffer(0, gm.vbuf.slice(..));
                pass.set_vertex_buffer(1, self.inst.slice(..));
                pass.set_index_buffer(gm.ibuf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(it.first..it.first + it.count, 0, it.inst_first..it.inst_first + it.inst_count);
            }
            if imm_verts > 0 {
                pass.set_pipeline(&self.main);
                pass.set_bind_group(1, &self.g1, &[0]);
                pass.set_bind_group(2, &self.white, &[]);
                pass.set_bind_group(3, &self.flat_normal, &[]);
                pass.set_vertex_buffer(0, self.imm.slice(..imm_bytes));
                pass.set_vertex_buffer(1, self.inst.slice(..));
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
        // 4a. Decals over what was drawn.
        if !decals.is_empty() {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rail-decals"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &self.post.hdr_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, self.w as f32, self.h as f32, 0.0, 1.0);
            pass.set_pipeline(&self.decal);
            pass.set_bind_group(0, &self.g0, &[]);
            pass.set_bind_group(3, &self.decal_depth, &[]);
            for (entry, tex) in &decals {
                pass.set_bind_group(1, &self.g1, &[entry * stride]);
                pass.set_bind_group(2, self.texture_bind(*tex), &[]);
                pass.draw(0..36, 0..1);
            }
        }
        self.decal_items = decals;
        self.draw_order = order;
        // 4b. Volumetric fog: light shafts, small, then added on.
        if f.look.fog.is_on() && f.look.fog.volumetric > 0.0 {
            let (vw, vh) = (self.w.div_ceil(VOL_SCALE).max(1), self.h.div_ceil(VOL_SCALE).max(1));
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rail-volume"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &self.volume_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_viewport(0.0, 0.0, vw as f32, vh as f32, 0.0, 1.0);
                pass.set_pipeline(&self.volume);
                pass.set_bind_group(0, &self.g0, &[]);
                pass.set_bind_group(1, &self.g1, &[0]);
                pass.set_bind_group(2, &self.white, &[]);
                pass.set_bind_group(3, &self.decal_depth, &[]);
                pass.draw(0..3, 0..1);
            }
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rail-volume-add"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &self.post.hdr_view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(0.0, 0.0, self.w as f32, self.h as f32, 0.0, 1.0);
            pass.set_pipeline(&self.volume_add);
            pass.set_bind_group(0, &self.g0, &[]);
            pass.set_bind_group(1, &self.g1, &[0]);
            pass.set_bind_group(2, &self.volume_bind, &[]);
            pass.set_bind_group(3, &self.decal_depth, &[]);
            pass.draw(0..3, 0..1);
        }
        // 4b. From the HDR image to the frame's image: AO, bloom, tone
        // mapping, FXAA.
        self.frames = self.frames.wrapping_add(1);
        let lut = f.look.grade.lut.and_then(|t| self.ensure_texture(t)).and_then(|i| self.textures[i].as_ref()).map(|t| (t.view.clone(), t.upload));
        self.post.run(&self.device, &self.queue, &mut enc, &self.color_view, &f.look, &f.proj, self.w, self.h, lut.as_ref().map(|(v, k)| (v, *k)), self.frames);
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
