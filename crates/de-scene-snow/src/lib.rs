//! GPU-accelerated Snow (`SnowLayer` 1D window ledges + particles + icicles + frost)
//! and Rain (`RainSim` streaks + ballistic splashes + offscreen wet-glass droplets).

pub mod ledge;
pub mod rain;
pub mod snowball;

use std::num::NonZeroU64;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bytemuck::{Pod, Zeroable};
use de_core::math::wind_vector;
use de_core::policy::is_own_overlay_class;
use de_core::presets::DriftSmoothing;
use de_core::types::{MonitorInfo, WindowRect};
use de_render::{OverlaySceneRenderer, PaceHint, SceneRenderContext, SharedSceneState};
use glam::Vec2;
use wgpu::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, BlendComponent,
    BlendFactor, BlendOperation, BlendState, Buffer, BufferBindingType, BufferDescriptor,
    BufferUsages, Color, ColorTargetState, ColorWrites, CompositeAlphaMode, ComputePipeline,
    ComputePipelineDescriptor, Device, Extent3d, FilterMode, FragmentState, LoadOp, Operations,
    PipelineLayoutDescriptor, PrimitiveState, RenderPass, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderModuleDescriptor, ShaderSource, ShaderStages, StoreOp, Texture,
    TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
    TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};

pub use ledge::{
    FLOOR_OWNER_ID, GpuLedgeMeta, GpuWindowDelta, GpuWindowRect, LedgeTracker, MAX_LEDGE_COLS,
    MAX_LEDGE_SLOTS, window_owner_id,
};
pub use rain::{GpuGlassBlob, GpuRainStreak, RainSim};
pub use snowball::{GpuSnowballSprite, SnowballSim};

const WINDOW_MASK_WGSL: &str = include_str!("../shaders/window_mask.wgsl");
const LEDGE_SIM_WGSL: &str = include_str!("../shaders/ledge_sim.wgsl");
const PARTICLES_WGSL: &str = include_str!("../shaders/particles.wgsl");
const ICICLES_FROST_WGSL: &str = include_str!("../shaders/icicles_frost.wgsl");
const COMPOSITE_WGSL: &str = include_str!("../shaders/composite.wgsl");
const RAIN_STREAKS_WGSL: &str = include_str!("../shaders/rain_streaks.wgsl");
const RAIN_GLASS_WGSL: &str = include_str!("../shaders/rain_glass.wgsl");
const SNOWBALL_WGSL: &str = include_str!("../shaders/snowball.wgsl");

const MAX_GPU_WINDOWS: usize = 256;
const SPAWN_RING_CAPACITY: u32 = 4096;
const MAX_RAIN_STREAKS: usize = 4096;
const MAX_GLASS_BLOBS: usize = 16384;
const GUST_SWEEP_SECS: f32 = 0.60;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct SimUniforms {
    pub screen_size: [f32; 2],
    pub grid_size: [u32; 2],
    pub cell_px: f32,
    pub scale_factor: f32,
    pub dt: f32,
    pub time: f32,
    pub wind_vec: [f32; 2],
    pub gustiness: f32,
    pub turbulence_octaves: u32,
    pub active_particles: u32,
    pub window_count: u32,
    pub flake_size_px: f32,
    pub style_mix: f32,
    pub accumulation_rate: f32,
    pub max_drift_px: f32,
    pub avalanche_rate: f32,
    pub melt_rate: f32,
    pub depth_layers: u32,
    pub drift_smoothing: u32,
    pub premultiplied: u32,
    pub frame_seed: u32,
    pub cursor_pos: [f32; 2],
    pub cursor_vel: [f32; 2],
    pub cursor_radius_px: f32,
    pub cursor_force: f32,
    pub window_shake_sensitivity: f32,
    pub delta_count: u32,
    pub icicles_enabled: u32,
    pub icicle_max_len_px: f32,
    pub icicles_detail: u32,
    pub frost_enabled: u32,
    pub frost_density: f32,
    pub frost_detail: u32,
    pub fog_intensity: f32,
    pub fog_level: u32,
    pub time_of_day_tint: f32,
    pub time_of_day_hour: f32,
    pub spawn_capacity: u32,
    pub wind_gust_enabled: u32,
    pub prev_cursor_pos: [f32; 2],
    pub snow_opacity: f32,
    pub sparkles_enabled: u32,
    pub shadow_tint: [f32; 3],
    pub blow_gust_active: u32,
    pub blow_gust_x: f32,
    pub blow_gust_dir: f32,
    pub snow_enabled: u32,
    pub rain_mist_intensity: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct MaskCell {
    pub owner_id: u32,
    pub flags: u32,
    pub slot_idx: u32,
    pub _pad0: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct LedgeCell {
    pub mass: f32,
    pub wetness: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct IcicleCell {
    pub length_px: f32,
    pub owner_id: u32,
    pub phase: f32,
    pub _pad0: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct Particle {
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub z_depth: f32,
    pub size: f32,
    pub rotation: f32,
    pub spin: f32,
    pub style_id: f32,
    pub life: f32,
    pub flags: u32,
    pub seed: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct SpawnParticle {
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub size: f32,
    pub flags: u32,
    pub _pad0: u32,
    pub _pad1: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct SpawnCtrl {
    pub write_head: u32,
    pub read_head: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct RainUniforms {
    pub screen_size: [f32; 2],
    pub premultiplied: u32,
    pub _pad0: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct GlassUniforms {
    pub screen_size: [f32; 2],
    pub texel_size: [f32; 2],
    pub premultiplied: u32,
    pub opacity: f32,
    pub _pad0: u32,
    pub _pad1: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct SnowballUniforms {
    pub screen_size: [f32; 2],
    pub sprite_count: u32,
    pub premultiplied: u32,
}

/// Converts global `WindowRect`s into sorted monitor-local physical `GpuWindowRect`s.
pub fn build_monitor_windows(monitor: &MonitorInfo, windows: &[WindowRect]) -> Vec<GpuWindowRect> {
    let scale = monitor.scale_factor.max(0.25);
    let mon_w = monitor.width.max(1) as f32;
    let mon_h = monitor.height.max(1) as f32;
    let mon_area = mon_w * mon_h;

    let mut visible: Vec<&WindowRect> = windows
        .iter()
        .filter(|w| !w.is_minimized && !w.is_on_other_desktop && w.width > 0 && w.height > 0)
        .filter(|w| !is_own_overlay_class(&w.app_class))
        .collect();

    visible.sort_by_key(|w| w.z_order);

    let mut out = Vec::with_capacity(visible.len().min(MAX_GPU_WINDOWS));
    for (idx, w) in visible.into_iter().enumerate() {
        let min_x = (w.x - monitor.x) as f32 * scale;
        let min_y = (w.y - monitor.y) as f32 * scale;
        let max_x = min_x + (w.width as f32 * scale);
        let max_y = min_y + (w.height as f32 * scale);

        if max_x <= 0.0 || max_y <= 0.0 || min_x >= mon_w || min_y >= mon_h {
            continue;
        }

        if w.is_desktop_or_panel {
            let clipped_w = (max_x.min(mon_w) - min_x.max(0.0)).max(0.0);
            let clipped_h = (max_y.min(mon_h) - min_y.max(0.0)).max(0.0);
            if clipped_w * clipped_h >= mon_area * 0.88 {
                continue;
            }
        }

        let mut flags = 0u32;
        if w.is_desktop_or_panel {
            flags |= 1;
        }
        if w.is_fullscreen {
            flags |= 2;
        }
        if w.is_maximized {
            flags |= 4;
        }

        out.push(GpuWindowRect {
            min_x,
            min_y,
            max_x,
            max_y,
            owner_id: window_owner_id(w.id),
            flags,
            slot_idx: (idx as u32).min(254),
            corner_radius_px: if w.is_fullscreen || w.is_maximized || w.is_desktop_or_panel {
                0.0
            } else {
                6.0 * scale
            },
        });

        if out.len() >= MAX_GPU_WINDOWS {
            break;
        }
    }

    out
}

fn local_hour_of_day() -> f32 {
    #[cfg(unix)]
    {
        // SAFETY: `libc::time` and `libc::localtime_r` write valid stack structs cleanly.
        unsafe {
            let now: libc::time_t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&now, &mut tm).is_null() {
                return (tm.tm_hour as f32) + (tm.tm_min as f32) / 60.0;
            }
        }
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() % 86_400)
        .unwrap_or(43_200);
    (secs as f32) / 3600.0
}

fn smoothing_code(s: DriftSmoothing) -> u32 {
    match s {
        DriftSmoothing::Nearest => 0,
        DriftSmoothing::Bilinear => 1,
        DriftSmoothing::SmoothSdf => 2,
        DriftSmoothing::SmoothSpecular => 3,
        DriftSmoothing::SubpixelRim => 4,
    }
}

struct SnowGpuResources {
    screen_w: u32,
    screen_h: u32,
    grid_w: u32,
    grid_h: u32,
    cell_px: u32,
    particle_cap: u32,
    uniform_buf: Buffer,
    window_buf: Buffer,
    delta_buf: Buffer,
    ledge_meta_buf: Buffer,
    particle_buf: Buffer,
    _mask_buf: Buffer,
    _ledge_a_buf: Buffer,
    _ledge_b_buf: Buffer,
    _ledge_deposit_buf: Buffer,
    _icicle_a_buf: Buffer,
    _icicle_b_buf: Buffer,
    _spawn_ctrl_buf: Buffer,
    _spawn_ring_buf: Buffer,
    rain_uniform_buf: Buffer,
    rain_streak_buf: Buffer,
    glass_uniform_buf: Buffer,
    glass_blob_buf: Buffer,
    snowball_uniform_buf: Buffer,
    snowball_sprite_buf: Buffer,
    snowball_bg: BindGroup,
    _rain_field_tex: Texture,
    rain_field_view: TextureView,
    _rain_field_sampler: Sampler,
    mask_bg: BindGroup,
    ledge_sim_bg: [BindGroup; 2],
    particles_bg: [BindGroup; 2],
    icicles_compute_bg: [BindGroup; 2],
    icicles_render_bg: [BindGroup; 2],
    composite_bg: [BindGroup; 2],
    rain_streaks_bg: BindGroup,
    rain_field_bg: BindGroup,
    rain_glass_bg: BindGroup,
}

/// Per-monitor GPU compute + render pipeline for Snow (`SnowLayer` 1D ledges, icicles, frost,
/// sparkles, wallpaper tint) and Rain (`RainSim` streaks, splashes, wet-glass droplets).
pub struct SnowMonitorScene {
    mask_bgl: BindGroupLayout,
    ledge_sim_bgl: BindGroupLayout,
    particles_bgl: BindGroupLayout,
    icicles_compute_bgl: BindGroupLayout,
    icicles_render_bgl: BindGroupLayout,
    composite_bgl: BindGroupLayout,
    rain_streaks_bgl: BindGroupLayout,
    rain_field_bgl: BindGroupLayout,
    rain_glass_bgl: BindGroupLayout,
    snowball_bgl: BindGroupLayout,
    mask_pipeline: ComputePipeline,
    ledge_sim_pipeline: ComputePipeline,
    particles_pipeline: ComputePipeline,
    icicles_compute_pipeline: ComputePipeline,
    icicles_render_pipeline: RenderPipeline,
    frost_render_pipeline: RenderPipeline,
    atmosphere_pipeline: RenderPipeline,
    drifts_pipeline: RenderPipeline,
    flakes_pipeline: RenderPipeline,
    rain_streaks_pipeline: RenderPipeline,
    rain_field_pipeline: RenderPipeline,
    rain_glass_pipeline: RenderPipeline,
    snowball_pipeline: RenderPipeline,
    resources: Option<SnowGpuResources>,
    ledge_tracker: LedgeTracker,
    rain_sim: RainSim,
    snowball_sim: SnowballSim,
    snowball_count: u32,
    last_pickup_seq: Option<u64>,
    ping_pong: usize,
    elapsed_time: f32,
    frame_counter: u32,
    active_particles: u32,
    rain_streak_count: u32,
    glass_blob_count: u32,
    cached_hour: f32,
    last_hour_check: Instant,
    prev_cursor_local: Option<[f32; 2]>,
    last_distinct_cursor: Option<[f32; 2]>,
    cursor_stale_secs: f32,
    smoothed_cursor_vel: [f32; 2],
    last_blow_seq: u64,
    gust_timer: f32,
    interactive_hold_secs: f32,
    lively_hold_secs: f32,
    prev_has_snow: Option<bool>,
}

impl SnowMonitorScene {
    /// Compiles all WGSL compute and render pipelines for the given swapchain format.
    pub fn new(device: &Device, surface_format: TextureFormat) -> Self {
        let mask_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-window-mask-wgsl"),
            source: ShaderSource::Wgsl(WINDOW_MASK_WGSL.into()),
        });
        let ledge_sim_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-ledge-sim-wgsl"),
            source: ShaderSource::Wgsl(LEDGE_SIM_WGSL.into()),
        });
        let particles_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-particles-wgsl"),
            source: ShaderSource::Wgsl(PARTICLES_WGSL.into()),
        });
        let icicles_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-icicles-frost-wgsl"),
            source: ShaderSource::Wgsl(ICICLES_FROST_WGSL.into()),
        });
        let composite_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-composite-wgsl"),
            source: ShaderSource::Wgsl(COMPOSITE_WGSL.into()),
        });
        let rain_streaks_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("rain-streaks-wgsl"),
            source: ShaderSource::Wgsl(RAIN_STREAKS_WGSL.into()),
        });
        let rain_glass_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("rain-glass-wgsl"),
            source: ShaderSource::Wgsl(RAIN_GLASS_WGSL.into()),
        });
        let snowball_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snowball-wgsl"),
            source: ShaderSource::Wgsl(SNOWBALL_WGSL.into()),
        });

        let mask_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-mask-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE, std::mem::size_of::<SimUniforms>()),
                storage_entry(1, ShaderStages::COMPUTE, true),
                storage_entry(2, ShaderStages::COMPUTE, false),
            ],
        });
        let ledge_sim_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-ledge-sim-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE, std::mem::size_of::<SimUniforms>()),
                storage_entry(1, ShaderStages::COMPUTE, true),
                storage_entry(2, ShaderStages::COMPUTE, true),
                storage_entry(3, ShaderStages::COMPUTE, false),
                storage_entry(4, ShaderStages::COMPUTE, false),
                storage_entry(5, ShaderStages::COMPUTE, false),
                storage_entry(6, ShaderStages::COMPUTE, false),
            ],
        });
        let particles_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-particles-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE, std::mem::size_of::<SimUniforms>()),
                storage_entry(1, ShaderStages::COMPUTE, false),
                storage_entry(2, ShaderStages::COMPUTE, true),
                storage_entry(3, ShaderStages::COMPUTE, true),
                storage_entry(4, ShaderStages::COMPUTE, true),
                storage_entry(5, ShaderStages::COMPUTE, false),
                storage_entry(6, ShaderStages::COMPUTE, false),
                storage_entry(7, ShaderStages::COMPUTE, false),
            ],
        });
        let icicles_compute_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-icicles-compute-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE, std::mem::size_of::<SimUniforms>()),
                storage_entry(2, ShaderStages::COMPUTE, true),
                storage_entry(3, ShaderStages::COMPUTE, true),
                storage_entry(4, ShaderStages::COMPUTE, false),
                storage_entry(5, ShaderStages::COMPUTE, false),
                storage_entry(6, ShaderStages::COMPUTE, false),
            ],
        });
        let icicles_render_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-icicles-render-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<SimUniforms>(),
                ),
                storage_entry(1, ShaderStages::FRAGMENT, true),
                storage_entry(2, ShaderStages::FRAGMENT, true),
                storage_entry(3, ShaderStages::FRAGMENT, true),
            ],
        });
        let composite_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-composite-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<SimUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(2, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(3, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(4, ShaderStages::VERTEX_FRAGMENT, true),
            ],
        });
        let rain_streaks_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("rain-streaks-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<RainUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX, true),
            ],
        });
        let rain_field_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("rain-field-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<GlassUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX, true),
            ],
        });
        let rain_glass_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("rain-glass-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<GlassUniforms>(),
                ),
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let snowball_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snowball-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<SnowballUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX, true),
            ],
        });

        let mask_pipeline =
            create_compute_pipeline(device, "snow-mask-pipeline", &mask_bgl, &mask_mod, "main");
        let ledge_sim_pipeline = create_compute_pipeline(
            device,
            "snow-ledge-sim-pipeline",
            &ledge_sim_bgl,
            &ledge_sim_mod,
            "main",
        );
        let particles_pipeline = create_compute_pipeline(
            device,
            "snow-particles-pipeline",
            &particles_bgl,
            &particles_mod,
            "main",
        );
        let icicles_compute_pipeline = create_compute_pipeline(
            device,
            "snow-icicles-compute-pipeline",
            &icicles_compute_bgl,
            &icicles_mod,
            "cs_icicles",
        );

        let icicles_render_pipeline = create_render_pipeline(
            device,
            "snow-icicles-render-pipeline",
            &icicles_render_bgl,
            &icicles_mod,
            "vs_fullscreen",
            "fs_icicles",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let frost_render_pipeline = create_render_pipeline(
            device,
            "snow-frost-render-pipeline",
            &icicles_render_bgl,
            &icicles_mod,
            "vs_fullscreen",
            "fs_frost",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let atmosphere_pipeline = create_render_pipeline(
            device,
            "snow-atmosphere-pipeline",
            &composite_bgl,
            &composite_mod,
            "vs_drifts",
            "fs_atmosphere",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let drifts_pipeline = create_render_pipeline(
            device,
            "snow-drifts-pipeline",
            &composite_bgl,
            &composite_mod,
            "vs_drifts",
            "fs_drifts",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let flakes_pipeline = create_render_pipeline(
            device,
            "snow-flakes-pipeline",
            &composite_bgl,
            &composite_mod,
            "vs_flakes",
            "fs_flakes",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let rain_streaks_pipeline = create_render_pipeline(
            device,
            "rain-streaks-pipeline",
            &rain_streaks_bgl,
            &rain_streaks_mod,
            "vs_rain",
            "fs_rain",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let additive_blend = BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
        };
        let rain_field_pipeline = create_render_pipeline(
            device,
            "rain-field-pipeline",
            &rain_field_bgl,
            &rain_glass_mod,
            "vs_blob",
            "fs_field",
            TextureFormat::Rgba16Float,
            additive_blend,
        );
        let rain_glass_pipeline = create_render_pipeline(
            device,
            "rain-glass-pipeline",
            &rain_glass_bgl,
            &rain_glass_mod,
            "vs_glass_fs",
            "fs_glass",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let snowball_pipeline = create_render_pipeline(
            device,
            "snowball-pipeline",
            &snowball_bgl,
            &snowball_mod,
            "vs_snowball",
            "fs_snowball",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );

        Self {
            mask_bgl,
            ledge_sim_bgl,
            particles_bgl,
            icicles_compute_bgl,
            icicles_render_bgl,
            composite_bgl,
            rain_streaks_bgl,
            rain_field_bgl,
            rain_glass_bgl,
            snowball_bgl,
            mask_pipeline,
            ledge_sim_pipeline,
            particles_pipeline,
            icicles_compute_pipeline,
            icicles_render_pipeline,
            frost_render_pipeline,
            atmosphere_pipeline,
            drifts_pipeline,
            flakes_pipeline,
            rain_streaks_pipeline,
            rain_field_pipeline,
            rain_glass_pipeline,
            snowball_pipeline,
            resources: None,
            ledge_tracker: LedgeTracker::new(),
            rain_sim: RainSim::new(0x51A7_900Du32),
            snowball_sim: SnowballSim::new(),
            snowball_count: 0,
            last_pickup_seq: None,
            ping_pong: 0,
            elapsed_time: 0.0,
            frame_counter: 1,
            active_particles: 0,
            rain_streak_count: 0,
            glass_blob_count: 0,
            cached_hour: local_hour_of_day(),
            last_hour_check: Instant::now(),
            prev_cursor_local: None,
            last_distinct_cursor: None,
            cursor_stale_secs: 0.0,
            smoothed_cursor_vel: [0.0, 0.0],
            last_blow_seq: 0,
            gust_timer: 0.0,
            interactive_hold_secs: 0.0,
            lively_hold_secs: 0.0,
            prev_has_snow: None,
        }
    }

    fn ensure_resources(
        &mut self,
        device: &Device,
        width: u32,
        height: u32,
        cell_px: u32,
        needed_particles: u32,
    ) {
        let screen_w = width.max(1);
        let screen_h = height.max(1);
        let cell_px = cell_px.clamp(1, 16);
        let grid_w = screen_w.div_ceil(cell_px).max(1);
        let grid_h = screen_h.div_ceil(cell_px).max(1);
        let target_cap = needed_particles.max(1024);

        let needs_rebuild = match &self.resources {
            None => true,
            Some(res) => {
                res.screen_w != screen_w
                    || res.screen_h != screen_h
                    || res.grid_w != grid_w
                    || res.grid_h != grid_h
                    || res.cell_px != cell_px
                    || res.particle_cap < target_cap
            }
        };

        if !needs_rebuild {
            return;
        }

        let grid_cells = (grid_w as usize) * (grid_h as usize);
        let ledge_cells = MAX_LEDGE_SLOTS * MAX_LEDGE_COLS;
        let particle_cap = self
            .resources
            .as_ref()
            .map(|r| r.particle_cap.max(target_cap))
            .unwrap_or(target_cap);

        let uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-uniforms"),
            size: std::mem::size_of::<SimUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let window_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-windows"),
            size: (MAX_GPU_WINDOWS * std::mem::size_of::<GpuWindowRect>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let delta_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-window-deltas"),
            size: (MAX_GPU_WINDOWS * std::mem::size_of::<GpuWindowDelta>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ledge_meta_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-ledge-metas"),
            size: (MAX_LEDGE_SLOTS * std::mem::size_of::<GpuLedgeMeta>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-particles"),
            size: (particle_cap as usize * std::mem::size_of::<Particle>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mask_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-mask-grid"),
            size: (grid_cells * std::mem::size_of::<MaskCell>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let ledge_a_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-ledge-a"),
            size: (ledge_cells * std::mem::size_of::<LedgeCell>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let ledge_b_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-ledge-b"),
            size: (ledge_cells * std::mem::size_of::<LedgeCell>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let ledge_deposit_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-ledge-deposit"),
            size: (ledge_cells * std::mem::size_of::<u32>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let icicle_a_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-icicle-ledge-a"),
            size: (ledge_cells * std::mem::size_of::<f32>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let icicle_b_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-icicle-ledge-b"),
            size: (ledge_cells * std::mem::size_of::<f32>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let spawn_ctrl_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-spawn-ctrl"),
            size: std::mem::size_of::<SpawnCtrl>() as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let spawn_ring_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-spawn-ring"),
            size: (SPAWN_RING_CAPACITY as usize * std::mem::size_of::<SpawnParticle>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let rain_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("rain-uniforms"),
            size: std::mem::size_of::<RainUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let rain_streak_buf = device.create_buffer(&BufferDescriptor {
            label: Some("rain-streaks"),
            size: (MAX_RAIN_STREAKS * std::mem::size_of::<GpuRainStreak>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glass_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("rain-glass-uniforms"),
            size: std::mem::size_of::<GlassUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let glass_blob_buf = device.create_buffer(&BufferDescriptor {
            label: Some("rain-glass-blobs"),
            size: (MAX_GLASS_BLOBS * std::mem::size_of::<GpuGlassBlob>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let snowball_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snowball-uniforms"),
            size: std::mem::size_of::<SnowballUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let snowball_sprite_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snowball-sprites"),
            size: (snowball::MAX_SNOWBALL_SPRITES * std::mem::size_of::<GpuSnowballSprite>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let rain_field_tex = device.create_texture(&TextureDescriptor {
            label: Some("rain-liquid-glass-field"),
            size: Extent3d {
                width: screen_w,
                height: screen_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let rain_field_view = rain_field_tex.create_view(&TextureViewDescriptor::default());
        let rain_field_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("rain-field-sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });

        let mask_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("snow-mask-bg"),
            layout: &self.mask_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: window_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: mask_buf.as_entire_binding(),
                },
            ],
        });

        let ledge_sim_bg = [
            make_ledge_sim_bg(
                device,
                &self.ledge_sim_bgl,
                &uniform_buf,
                &ledge_meta_buf,
                &ledge_a_buf,
                &ledge_b_buf,
                &ledge_deposit_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
            make_ledge_sim_bg(
                device,
                &self.ledge_sim_bgl,
                &uniform_buf,
                &ledge_meta_buf,
                &ledge_b_buf,
                &ledge_a_buf,
                &ledge_deposit_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
        ];

        let particles_bg = [
            make_particles_bg(
                device,
                &self.particles_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &ledge_meta_buf,
                &ledge_a_buf,
                &ledge_deposit_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
            make_particles_bg(
                device,
                &self.particles_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &ledge_meta_buf,
                &ledge_b_buf,
                &ledge_deposit_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
        ];

        let icicles_compute_bg = [
            make_icicles_compute_bg(
                device,
                &self.icicles_compute_bgl,
                &uniform_buf,
                &ledge_meta_buf,
                &icicle_a_buf,
                &icicle_b_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
            make_icicles_compute_bg(
                device,
                &self.icicles_compute_bgl,
                &uniform_buf,
                &ledge_meta_buf,
                &icicle_b_buf,
                &icicle_a_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
        ];

        let icicles_render_bg = [
            make_icicles_render_bg(
                device,
                &self.icicles_render_bgl,
                &uniform_buf,
                &mask_buf,
                &ledge_meta_buf,
                &icicle_a_buf,
            ),
            make_icicles_render_bg(
                device,
                &self.icicles_render_bgl,
                &uniform_buf,
                &mask_buf,
                &ledge_meta_buf,
                &icicle_b_buf,
            ),
        ];

        let composite_bg = [
            make_composite_bg(
                device,
                &self.composite_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &ledge_meta_buf,
                &ledge_a_buf,
            ),
            make_composite_bg(
                device,
                &self.composite_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &ledge_meta_buf,
                &ledge_b_buf,
            ),
        ];

        let rain_streaks_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("rain-streaks-bg"),
            layout: &self.rain_streaks_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: rain_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: rain_streak_buf.as_entire_binding(),
                },
            ],
        });

        let rain_field_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("rain-field-bg"),
            layout: &self.rain_field_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: glass_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: glass_blob_buf.as_entire_binding(),
                },
            ],
        });

        let rain_glass_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("rain-glass-bg"),
            layout: &self.rain_glass_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: glass_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rain_field_view),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(&rain_field_sampler),
                },
            ],
        });

        let snowball_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("snowball-bg"),
            layout: &self.snowball_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: snowball_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: snowball_sprite_buf.as_entire_binding(),
                },
            ],
        });

        self.resources = Some(SnowGpuResources {
            screen_w,
            screen_h,
            grid_w,
            grid_h,
            cell_px,
            particle_cap,
            uniform_buf,
            window_buf,
            delta_buf,
            ledge_meta_buf,
            particle_buf,
            _mask_buf: mask_buf,
            _ledge_a_buf: ledge_a_buf,
            _ledge_b_buf: ledge_b_buf,
            _ledge_deposit_buf: ledge_deposit_buf,
            _icicle_a_buf: icicle_a_buf,
            _icicle_b_buf: icicle_b_buf,
            _spawn_ctrl_buf: spawn_ctrl_buf,
            _spawn_ring_buf: spawn_ring_buf,
            rain_uniform_buf,
            rain_streak_buf,
            glass_uniform_buf,
            glass_blob_buf,
            snowball_uniform_buf,
            snowball_sprite_buf,
            snowball_bg,
            _rain_field_tex: rain_field_tex,
            rain_field_view,
            _rain_field_sampler: rain_field_sampler,
            mask_bg,
            ledge_sim_bg,
            particles_bg,
            icicles_compute_bg,
            icicles_render_bg,
            composite_bg,
            rain_streaks_bg,
            rain_field_bg,
            rain_glass_bg,
        });
        self.ping_pong = 0;
        self.ledge_tracker.clear();
    }
}

impl OverlaySceneRenderer for SnowMonitorScene {
    fn desired_pace(&self) -> PaceHint {
        if self.snowball_sim.is_active()
            || self.interactive_hold_secs > 0.0
            || self.gust_timer > 0.0
        {
            PaceHint::Interactive
        } else if self.lively_hold_secs > 0.0 {
            PaceHint::Lively
        } else {
            PaceHint::Calm
        }
    }

    fn prepare_and_simulate(&mut self, ctx: &mut SceneRenderContext<'_>) {
        let cfg = &ctx.state.config;
        let has_snow = cfg.scene.has_snow();
        let has_rain = cfg.scene.has_rain();

        if self.prev_has_snow == Some(true) && !has_snow {
            // Smooth wind gust transition when switching out of snow mode
            self.gust_timer = GUST_SWEEP_SECS;
        }
        self.prev_has_snow = Some(has_snow);

        if self.last_blow_seq != ctx.state.blow_away_seq {
            self.last_blow_seq = ctx.state.blow_away_seq;
            self.gust_timer = GUST_SWEEP_SECS;
            self.interactive_hold_secs = self.interactive_hold_secs.max(0.75);
        }

        let max_for_preset = cfg.quality.max_particles_per_monitor;
        let active_particles = if has_snow {
            ((max_for_preset as f32) * cfg.snow.intensity.clamp(0.0, 2.0))
                .round()
                .clamp(0.0, max_for_preset as f32) as u32
        } else {
            0
        };

        self.ensure_resources(
            ctx.device,
            ctx.monitor.width,
            ctx.monitor.height,
            cfg.quality.grid_cell_size_px,
            max_for_preset,
        );

        let Some(res) = self.resources.as_ref() else {
            return;
        };

        self.active_particles = active_particles.min(res.particle_cap);
        self.elapsed_time += ctx.dt_secs;
        self.frame_counter = self.frame_counter.wrapping_add(1);
        self.interactive_hold_secs = (self.interactive_hold_secs - ctx.dt_secs).max(0.0);
        self.lively_hold_secs = (self.lively_hold_secs - ctx.dt_secs).max(0.0);

        if self.last_hour_check.elapsed().as_secs() >= 5 {
            self.cached_hour = local_hour_of_day();
            self.last_hour_check = Instant::now();
        }

        let scale = ctx.monitor.scale_factor.max(0.25);
        let cursor_local_x = (ctx.state.cursor.x - ctx.monitor.x as f32) * scale;
        let cursor_local_y = (ctx.state.cursor.y - ctx.monitor.y as f32) * scale;
        let cur_pos = [cursor_local_x, cursor_local_y];
        let dt_sim = ctx.dt_secs.max(0.001);

        let prev_frame_pos = self.prev_cursor_local.unwrap_or(cur_pos);
        let jump_dist = ((cur_pos[0] - prev_frame_pos[0]).powi(2)
            + (cur_pos[1] - prev_frame_pos[1]).powi(2))
        .sqrt();
        let swept_prev_pos = if jump_dist > 360.0 * scale {
            cur_pos
        } else {
            prev_frame_pos
        };
        self.prev_cursor_local = Some(cur_pos);

        if let Some(last) = self.last_distinct_cursor {
            let dx = cur_pos[0] - last[0];
            let dy = cur_pos[1] - last[1];
            let moved_sq = dx * dx + dy * dy;
            let accum_dt = (self.cursor_stale_secs + dt_sim).max(0.004);
            if moved_sq > 0.25 {
                let inst_vx = (dx / accum_dt).clamp(-4500.0, 4500.0);
                let inst_vy = (dy / accum_dt).clamp(-4500.0, 4500.0);
                let vel_blend = (1.0 - (-accum_dt * 18.0).exp()).clamp(0.18, 0.85);
                self.smoothed_cursor_vel = [
                    self.smoothed_cursor_vel[0] * (1.0 - vel_blend) + inst_vx * vel_blend,
                    self.smoothed_cursor_vel[1] * (1.0 - vel_blend) + inst_vy * vel_blend,
                ];
                self.last_distinct_cursor = Some(cur_pos);
                self.cursor_stale_secs = 0.0;
                if moved_sq > 9.0 {
                    self.interactive_hold_secs = 0.45;
                }
            } else {
                self.cursor_stale_secs += dt_sim;
                if self.cursor_stale_secs > 0.045 {
                    let decay = (-dt_sim * 16.0).exp();
                    self.smoothed_cursor_vel[0] *= decay;
                    self.smoothed_cursor_vel[1] *= decay;
                    if self.smoothed_cursor_vel[0].abs() < 2.0
                        && self.smoothed_cursor_vel[1].abs() < 2.0
                    {
                        self.smoothed_cursor_vel = [0.0, 0.0];
                    }
                }
            }
        } else {
            self.last_distinct_cursor = Some(cur_pos);
            self.cursor_stale_secs = 0.0;
            self.smoothed_cursor_vel = [0.0, 0.0];
        }

        let pickup_pressed = self
            .last_pickup_seq
            .replace(ctx.state.snowball_pickup_seq)
            .is_some_and(|prev| prev != ctx.state.snowball_pickup_seq);

        self.snowball_sim.step(
            ctx.monitor,
            &ctx.state.windows,
            Vec2::new(cursor_local_x / scale, cursor_local_y / scale),
            Vec2::new(
                self.smoothed_cursor_vel[0] / scale,
                self.smoothed_cursor_vel[1] / scale,
            ),
            ctx.dt_secs,
            pickup_pressed,
            cfg.snow.max_drift_height_px,
            cfg.snow.opacity,
            has_snow,
        );

        let wind = wind_vector(cfg.snow.wind_direction_deg, cfg.snow.wind_strength);
        let gust_dir = if wind.x < -5.0 { -1.0 } else { 1.0 };
        let blow_gust = if self.gust_timer > 0.0 {
            let progress = 1.0 - (self.gust_timer / GUST_SWEEP_SECS).clamp(0.0, 1.0);
            self.gust_timer = (self.gust_timer - ctx.dt_secs).max(0.0);
            let mon_w_phys = ctx.monitor.width.max(1) as f32;
            let gust_x = if gust_dir > 0.0 {
                -150.0 + progress * (mon_w_phys + 300.0)
            } else {
                (mon_w_phys + 150.0) - progress * (mon_w_phys + 300.0)
            };
            Some((gust_x, gust_dir))
        } else {
            None
        };

        // Step SnowLayer 1D window ledges (always stepped if snow enabled or gust active)
        let ledge_out = self.ledge_tracker.step(
            ctx.monitor,
            &ctx.state.monitor_layout,
            &ctx.state.windows,
            ctx.dt_secs,
            cfg.snow.window_shake_sensitivity,
            cfg.snow.rounded_corners,
            cfg.snow.corner_radius_px,
            cfg.snow.max_drift_height_px,
            res.cell_px as f32,
        );

        if ledge_out.any_interactive {
            self.interactive_hold_secs = self.interactive_hold_secs.max(0.45);
        }

        if !ledge_out.gpu_windows.is_empty() {
            ctx.queue.write_buffer(
                &res.window_buf,
                0,
                bytemuck::cast_slice(&ledge_out.gpu_windows),
            );
        }
        ctx.queue.write_buffer(
            &res.ledge_meta_buf,
            0,
            bytemuck::cast_slice(&ledge_out.ledge_metas),
        );
        let delta_count = ledge_out.deltas.len().min(MAX_GPU_WINDOWS) as u32;
        if delta_count > 0 {
            ctx.queue.write_buffer(
                &res.delta_buf,
                0,
                bytemuck::cast_slice(&ledge_out.deltas[..delta_count as usize]),
            );
        }

        let icicles_on = has_snow && cfg.atmosphere.icicles_enabled && cfg.quality.icicles_enabled;
        let frost_on = has_snow && cfg.atmosphere.frost_enabled && cfg.quality.frost_enabled;
        let tod_tint = if cfg.atmosphere.time_of_day_tint && cfg.quality.time_of_day_tint_enabled {
            0.85
        } else {
            0.0
        };
        let shadow_tint = if cfg.snow.wallpaper_shadow_tint {
            ctx.state.wallpaper_tint
        } else {
            [0.76, 0.87, 0.98]
        };

        let uniforms = SimUniforms {
            screen_size: [
                ctx.monitor.width.max(1) as f32,
                ctx.monitor.height.max(1) as f32,
            ],
            grid_size: [res.grid_w, res.grid_h],
            cell_px: res.cell_px as f32,
            scale_factor: scale,
            dt: ctx.dt_secs,
            time: self.elapsed_time,
            wind_vec: [wind.x, wind.y],
            gustiness: cfg.snow.gustiness,
            turbulence_octaves: cfg.quality.wind_turbulence_octaves,
            active_particles: self.active_particles,
            window_count: ledge_out.gpu_windows.len() as u32,
            flake_size_px: cfg.snow.flake_size_px,
            style_mix: cfg.snow.style_mix,
            accumulation_rate: cfg.snow.accumulation_rate,
            max_drift_px: cfg.snow.max_drift_height_px,
            avalanche_rate: cfg.snow.avalanche_rate,
            melt_rate: cfg.snow.melt_rate,
            depth_layers: cfg.quality.depth_layers,
            drift_smoothing: smoothing_code(cfg.quality.drift_smoothing),
            premultiplied: u32::from(ctx.alpha_mode == CompositeAlphaMode::PreMultiplied),
            frame_seed: self.frame_counter.wrapping_mul(747_796_405) ^ (ctx.monitor.id as u32),
            cursor_pos: [cursor_local_x, cursor_local_y],
            cursor_vel: self.smoothed_cursor_vel,
            cursor_radius_px: cfg.snow.cursor_radius_px,
            cursor_force: cfg.snow.cursor_force,
            window_shake_sensitivity: cfg.snow.window_shake_sensitivity,
            delta_count,
            icicles_enabled: u32::from(icicles_on),
            icicle_max_len_px: cfg.atmosphere.icicle_max_length_px,
            icicles_detail: cfg.quality.icicles_detail_level,
            frost_enabled: u32::from(frost_on),
            frost_density: cfg.atmosphere.frost_density,
            frost_detail: cfg.quality.frost_detail_level,
            fog_intensity: cfg.atmosphere.fog_blizzard_intensity,
            fog_level: cfg.quality.fog_blizzard_level,
            time_of_day_tint: tod_tint,
            time_of_day_hour: self.cached_hour,
            spawn_capacity: SPAWN_RING_CAPACITY,
            wind_gust_enabled: u32::from(cfg.quality.wind_gusts_enabled),
            prev_cursor_pos: swept_prev_pos,
            snow_opacity: cfg.snow.opacity.clamp(0.0, 1.0),
            sparkles_enabled: u32::from(cfg.snow.drift_sparkles),
            shadow_tint,
            blow_gust_active: u32::from(blow_gust.is_some()),
            blow_gust_x: blow_gust.map(|(x, _)| x).unwrap_or(0.0),
            blow_gust_dir: gust_dir,
            snow_enabled: u32::from(has_snow),
            rain_mist_intensity: if has_rain { cfg.rain.mist_intensity } else { 0.0 },
        };
        ctx.queue
            .write_buffer(&res.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        self.snowball_count = self.snowball_sim.sprites().len() as u32;
        if self.snowball_count > 0 {
            let su = SnowballUniforms {
                screen_size: [res.screen_w as f32, res.screen_h as f32],
                sprite_count: self.snowball_count,
                premultiplied: u32::from(ctx.alpha_mode == CompositeAlphaMode::PreMultiplied),
            };
            ctx.queue
                .write_buffer(&res.snowball_uniform_buf, 0, bytemuck::bytes_of(&su));
            ctx.queue.write_buffer(
                &res.snowball_sprite_buf,
                0,
                bytemuck::cast_slice(self.snowball_sim.sprites()),
            );
        }

        let read_idx = self.ping_pong;
        let gx_groups = res.grid_w.div_ceil(8);
        let gy_groups = res.grid_h.div_ceil(8);
        let mask_dirty = ledge_out.mask_dirty || self.frame_counter <= 2;

        {
            let mut cpass = ctx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("snow-compute-pass"),
                timestamp_writes: None,
            });

            if mask_dirty {
                cpass.set_pipeline(&self.mask_pipeline);
                cpass.set_bind_group(0, &res.mask_bg, &[]);
                cpass.dispatch_workgroups(gx_groups, gy_groups, 1);
            }

            if has_snow {
                if self.active_particles > 0 {
                    cpass.set_pipeline(&self.particles_pipeline);
                    cpass.set_bind_group(0, &res.particles_bg[read_idx], &[]);
                    cpass.dispatch_workgroups(self.active_particles.div_ceil(64), 1, 1);
                }

                cpass.set_pipeline(&self.ledge_sim_pipeline);
                cpass.set_bind_group(0, &res.ledge_sim_bg[read_idx], &[]);
                cpass.dispatch_workgroups(
                    (MAX_LEDGE_COLS as u32).div_ceil(64),
                    MAX_LEDGE_SLOTS as u32,
                    1,
                );

                cpass.set_pipeline(&self.icicles_compute_pipeline);
                cpass.set_bind_group(0, &res.icicles_compute_bg[read_idx], &[]);
                cpass.dispatch_workgroups(
                    (MAX_LEDGE_COLS as u32).div_ceil(64),
                    MAX_LEDGE_SLOTS as u32,
                    1,
                );
            }
        }

        // Step Rain simulation + offscreen wet-glass scalar-field pass
        if has_rain {
            let rain_wind = wind_vector(cfg.rain.wind_direction_deg, cfg.rain.wind_strength);
            let rain_out = self.rain_sim.step(
                ctx.monitor,
                &ctx.state.windows,
                Vec2::new(cursor_local_x / scale, cursor_local_y / scale),
                Vec2::new(
                    self.smoothed_cursor_vel[0] / scale,
                    self.smoothed_cursor_vel[1] / scale,
                ),
                rain_wind,
                ctx.dt_secs,
                &cfg.rain,
                cfg.snow.rounded_corners,
                cfg.snow.corner_radius_px,
                cfg.snow.window_shake_sensitivity,
                blow_gust.map(|(gx, gd)| (gx / scale, gd)),
            );

            if rain_out.any_interactive {
                self.interactive_hold_secs = self.interactive_hold_secs.max(0.35);
            }
            if rain_out.any_lively {
                self.lively_hold_secs = self.lively_hold_secs.max(0.25);
            }

            self.rain_streak_count = rain_out.streaks.len().min(MAX_RAIN_STREAKS) as u32;
            if self.rain_streak_count > 0 {
                let ru = RainUniforms {
                    screen_size: [res.screen_w as f32, res.screen_h as f32],
                    premultiplied: u32::from(ctx.alpha_mode == CompositeAlphaMode::PreMultiplied),
                    _pad0: 0,
                };
                ctx.queue
                    .write_buffer(&res.rain_uniform_buf, 0, bytemuck::bytes_of(&ru));
                ctx.queue.write_buffer(
                    &res.rain_streak_buf,
                    0,
                    bytemuck::cast_slice(&rain_out.streaks[..self.rain_streak_count as usize]),
                );
            }

            self.glass_blob_count = rain_out.glass_blobs.len().min(MAX_GLASS_BLOBS) as u32;
            if self.glass_blob_count > 0 {
                let gu = GlassUniforms {
                    screen_size: [res.screen_w as f32, res.screen_h as f32],
                    texel_size: [1.0 / res.screen_w as f32, 1.0 / res.screen_h as f32],
                    premultiplied: u32::from(ctx.alpha_mode == CompositeAlphaMode::PreMultiplied),
                    opacity: cfg.rain.opacity.clamp(0.0, 1.0),
                    _pad0: 0,
                    _pad1: 0,
                };
                ctx.queue
                    .write_buffer(&res.glass_uniform_buf, 0, bytemuck::bytes_of(&gu));
                ctx.queue.write_buffer(
                    &res.glass_blob_buf,
                    0,
                    bytemuck::cast_slice(&rain_out.glass_blobs[..self.glass_blob_count as usize]),
                );

                // Offscreen wet-glass scalar-field accumulation pass (only when glass drops exist!)
                let mut fpass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("rain-wet-glass-field-pass"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &res.rain_field_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::TRANSPARENT),
                            store: StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                fpass.set_pipeline(&self.rain_field_pipeline);
                fpass.set_bind_group(0, &res.rain_field_bg, &[]);
                fpass.draw(0..6, 0..self.glass_blob_count);
            }
        } else {
            self.rain_streak_count = 0;
            self.glass_blob_count = 0;
            self.rain_sim.clear();
        }

        if has_snow {
            self.ping_pong = read_idx ^ 1;
        }
        let _ = &res.particle_buf;
    }

    fn render_into_pass(
        &mut self,
        pass: &mut RenderPass<'_>,
        _monitor: &MonitorInfo,
        state: &SharedSceneState,
    ) {
        let Some(res) = self.resources.as_ref() else {
            return;
        };
        let cfg = &state.config;
        let has_snow = cfg.scene.has_snow();
        let has_rain = cfg.scene.has_rain();
        let bg = &res.composite_bg[self.ping_pong];

        let draw_snow_fog = has_snow
            && cfg.quality.fog_blizzard_level > 0
            && cfg.atmosphere.fog_blizzard_intensity > 0.005;
        let draw_rain_mist = has_rain && cfg.rain.mist_intensity > 0.005;
        if draw_snow_fog || draw_rain_mist {
            pass.set_pipeline(&self.atmosphere_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        }

        if has_snow {
            pass.set_pipeline(&self.drifts_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);

            if cfg.atmosphere.frost_enabled
                && cfg.quality.frost_enabled
                && cfg.quality.frost_detail_level > 0
                && cfg.atmosphere.frost_density > 0.005
            {
                pass.set_pipeline(&self.frost_render_pipeline);
                pass.set_bind_group(0, &res.icicles_render_bg[self.ping_pong], &[]);
                pass.draw(0..3, 0..1);
            }

            if cfg.atmosphere.icicles_enabled
                && cfg.quality.icicles_enabled
                && cfg.quality.icicles_detail_level > 0
            {
                pass.set_pipeline(&self.icicles_render_pipeline);
                pass.set_bind_group(0, &res.icicles_render_bg[self.ping_pong], &[]);
                pass.draw(0..3, 0..1);
            }

            if self.active_particles > 0 {
                pass.set_pipeline(&self.flakes_pipeline);
                pass.set_bind_group(0, bg, &[]);
                pass.draw(0..6, 0..self.active_particles);
            }

            if self.snowball_count > 0 {
                pass.set_pipeline(&self.snowball_pipeline);
                pass.set_bind_group(0, &res.snowball_bg, &[]);
                pass.draw(0..6, 0..self.snowball_count);
            }
        }

        if has_rain {
            if self.glass_blob_count > 0 {
                pass.set_pipeline(&self.rain_glass_pipeline);
                pass.set_bind_group(0, &res.rain_glass_bg, &[]);
                pass.draw(0..3, 0..1);
            }
            if self.rain_streak_count > 0 {
                pass.set_pipeline(&self.rain_streaks_pipeline);
                pass.set_bind_group(0, &res.rain_streaks_bg, &[]);
                pass.draw(0..6, 0..self.rain_streak_count);
            }
        }
    }
}

fn uniform_entry(binding: u32, visibility: ShaderStages, size_bytes: usize) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(size_bytes as u64),
        },
        count: None,
    }
}

fn storage_entry(binding: u32, visibility: ShaderStages, read_only: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn create_compute_pipeline(
    device: &Device,
    label: &str,
    bgl: &BindGroupLayout,
    module: &wgpu::ShaderModule,
    entry_point: &str,
) -> ComputePipeline {
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(bgl)],
        immediate_size: 0,
    });
    device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        module,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn create_render_pipeline(
    device: &Device,
    label: &str,
    bgl: &BindGroupLayout,
    module: &wgpu::ShaderModule,
    vs_entry: &str,
    fs_entry: &str,
    surface_format: TextureFormat,
    blend: BlendState,
) -> RenderPipeline {
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(bgl)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&layout),
        vertex: VertexState {
            module,
            entry_point: Some(vs_entry),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module,
            entry_point: Some(fs_entry),
            targets: &[Some(ColorTargetState {
                format: surface_format,
                blend: Some(blend),
                write_mask: ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn make_ledge_sim_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    ledge_meta_buf: &Buffer,
    ledge_in: &Buffer,
    ledge_out: &Buffer,
    ledge_deposit_buf: &Buffer,
    spawn_ctrl_buf: &Buffer,
    spawn_ring_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow-ledge-sim-bg"),
        layout: bgl,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: ledge_meta_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: ledge_in.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: ledge_out.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: ledge_deposit_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: spawn_ctrl_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 6,
                resource: spawn_ring_buf.as_entire_binding(),
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn make_particles_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    particle_buf: &Buffer,
    mask_buf: &Buffer,
    ledge_meta_buf: &Buffer,
    ledge_buf: &Buffer,
    ledge_deposit_buf: &Buffer,
    spawn_ctrl_buf: &Buffer,
    spawn_ring_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow-particles-bg"),
        layout: bgl,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: particle_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: mask_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: ledge_meta_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: ledge_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: ledge_deposit_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 6,
                resource: spawn_ctrl_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 7,
                resource: spawn_ring_buf.as_entire_binding(),
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn make_icicles_compute_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    ledge_meta_buf: &Buffer,
    icicle_in: &Buffer,
    icicle_out: &Buffer,
    spawn_ctrl_buf: &Buffer,
    spawn_ring_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow-icicles-compute-bg"),
        layout: bgl,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: ledge_meta_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: icicle_in.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: icicle_out.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: spawn_ctrl_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 6,
                resource: spawn_ring_buf.as_entire_binding(),
            },
        ],
    })
}

fn make_icicles_render_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    mask_buf: &Buffer,
    ledge_meta_buf: &Buffer,
    icicle_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow-icicles-render-bg"),
        layout: bgl,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: mask_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: ledge_meta_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: icicle_buf.as_entire_binding(),
            },
        ],
    })
}

fn make_composite_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    particle_buf: &Buffer,
    mask_buf: &Buffer,
    ledge_meta_buf: &Buffer,
    ledge_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow-composite-bg"),
        layout: bgl,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: particle_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: mask_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: ledge_meta_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: ledge_buf.as_entire_binding(),
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_struct_sizes_match_wgsl_layouts() {
        assert_eq!(std::mem::size_of::<SimUniforms>(), 224);
        assert_eq!(std::mem::size_of::<GpuWindowRect>(), 32);
        assert_eq!(std::mem::size_of::<GpuLedgeMeta>(), 64);
        assert_eq!(std::mem::size_of::<GpuWindowDelta>(), 32);
        assert_eq!(std::mem::size_of::<MaskCell>(), 16);
        assert_eq!(std::mem::size_of::<LedgeCell>(), 8);
        assert_eq!(std::mem::size_of::<IcicleCell>(), 16);
        assert_eq!(std::mem::size_of::<Particle>(), 48);
        assert_eq!(std::mem::size_of::<SpawnParticle>(), 32);
        assert_eq!(std::mem::size_of::<SpawnCtrl>(), 8);
        assert_eq!(std::mem::size_of::<RainUniforms>(), 16);
        assert_eq!(std::mem::size_of::<GpuRainStreak>(), 32);
        assert_eq!(std::mem::size_of::<GlassUniforms>(), 32);
        assert_eq!(std::mem::size_of::<GpuGlassBlob>(), 32);
        assert_eq!(std::mem::size_of::<SnowballUniforms>(), 16);
        assert_eq!(std::mem::size_of::<GpuSnowballSprite>(), 32);
    }

    #[test]
    fn wgsl_shaders_parse_and_validate_cleanly() {
        for (name, src) in [
            ("window_mask.wgsl", WINDOW_MASK_WGSL),
            ("ledge_sim.wgsl", LEDGE_SIM_WGSL),
            ("particles.wgsl", PARTICLES_WGSL),
            ("icicles_frost.wgsl", ICICLES_FROST_WGSL),
            ("composite.wgsl", COMPOSITE_WGSL),
            ("rain_streaks.wgsl", RAIN_STREAKS_WGSL),
            ("rain_glass.wgsl", RAIN_GLASS_WGSL),
            ("snowball.wgsl", SNOWBALL_WGSL),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("WGSL parse failed for {name}:\n{}", e.emit_to_string(src)));
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("WGSL validation failed for {name}: {e:?}"));
        }
    }

    #[test]
    fn build_monitor_windows_culls_and_scales_per_monitor() {
        let m2 = MonitorInfo {
            id: 2,
            name: "HDMI-A-2".into(),
            x: 1920,
            y: 0,
            width: 1366,
            height: 768,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        };
        let wins = vec![
            WindowRect {
                id: 10,
                x: 100,
                y: 100,
                width: 800,
                height: 600,
                z_order: 1,
                app_class: "firefox".into(),
                ..Default::default()
            },
            WindowRect {
                id: 11,
                x: 1920,
                y: 0,
                width: 1366,
                height: 768,
                z_order: 0,
                is_desktop_or_panel: true,
                app_class: "plasmashell".into(),
                ..Default::default()
            },
            WindowRect {
                id: 12,
                x: 2020,
                y: 100,
                width: 600,
                height: 400,
                z_order: 2,
                app_class: "org.kde.konsole".into(),
                ..Default::default()
            },
        ];

        let gpu_wins = build_monitor_windows(&m2, &wins);
        assert_eq!(gpu_wins.len(), 1);
        assert!((gpu_wins[0].min_x - 100.0).abs() < 1e-4);
        assert!((gpu_wins[0].min_y - 100.0).abs() < 1e-4);
        assert!((gpu_wins[0].max_x - 700.0).abs() < 1e-4);
    }

    #[test]
    fn headless_wgpu_renders_snow_rain_and_mix_without_validation_errors() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }));
        let Ok(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let format = TextureFormat::Bgra8Unorm;
        let target_tex = device.create_texture(&TextureDescriptor {
            label: Some("test-target"),
            size: Extent3d {
                width: 640,
                height: 360,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let target_view = target_tex.create_view(&TextureViewDescriptor::default());

        let monitor = MonitorInfo {
            id: 1,
            name: "HEADLESS".into(),
            x: 0,
            y: 0,
            width: 640,
            height: 360,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        };
        let win = WindowRect {
            id: 101,
            x: 80,
            y: 120,
            width: 480,
            height: 180,
            z_order: 1,
            app_class: "test".into(),
            ..Default::default()
        };

        let mut scene = SnowMonitorScene::new(&device, format);
        let mut state = SharedSceneState {
            windows: std::sync::Arc::new(vec![win]),
            monitor_layout: std::sync::Arc::new(vec![monitor.clone()]),
            ..Default::default()
        };

        use de_core::types::SceneMode;
        let modes = [
            (SceneMode::Snow, false),
            (SceneMode::Rain, false),
            (SceneMode::Snow, true),
            (SceneMode::Snow, false),
        ];

        for (primary, mix) in modes {
            state.config.scene.primary = primary;
            state.config.scene.mix_enabled = mix;
            state.config.scene.secondary = primary.other();
            state.revision += 1;

            for _ in 0..25 {
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("test-frame"),
                });
                {
                    let mut ctx = SceneRenderContext {
                        device: &device,
                        queue: &queue,
                        encoder: &mut encoder,
                        target_view: &target_view,
                        surface_format: format,
                        alpha_mode: CompositeAlphaMode::PreMultiplied,
                        monitor: &monitor,
                        dt_secs: 0.016,
                        state: &state,
                    };
                    scene.prepare_and_simulate(&mut ctx);
                }
                {
                    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                        label: Some("test-pass"),
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: &target_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: Operations {
                                load: LoadOp::Clear(Color::TRANSPARENT),
                                store: StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    scene.render_into_pass(&mut pass, &monitor, &state);
                }
                queue.submit(Some(encoder.finish()));
            }
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
}
