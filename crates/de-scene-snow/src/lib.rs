//! GPU-accelerated snow simulation and rendering (`de-scene-snow`).
//!
//! Executes all window occlusion masking, window-motion snow advection, shake/close burst
//! spawning, cellular-automata avalanches/wind/melting, cursor interaction, icicle growth,
//! border frost, blizzard mist, and time-of-day tinting on the GPU via WGSL shaders.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bytemuck::{Pod, Zeroable};
use de_core::math::wind_vector;
use de_core::policy::is_own_overlay_class;
use de_core::presets::DriftSmoothing;
use de_core::types::{MonitorInfo, WindowRect};
use de_render::{OverlaySceneRenderer, SceneRenderContext, SharedSceneState};
use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingType, BlendState, Buffer, BufferBindingType, BufferDescriptor,
    BufferUsages, ColorTargetState, ColorWrites, CompositeAlphaMode, ComputePipeline,
    ComputePipelineDescriptor, Device, FragmentState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPass, RenderPipeline, RenderPipelineDescriptor, ShaderModuleDescriptor, ShaderSource,
    ShaderStages, TextureFormat, VertexState,
};

const WINDOW_MASK_WGSL: &str = include_str!("../shaders/window_mask.wgsl");
const PARTICLES_WGSL: &str = include_str!("../shaders/particles.wgsl");
const SNOW_GRID_WGSL: &str = include_str!("../shaders/snow_grid.wgsl");
const ICICLES_FROST_WGSL: &str = include_str!("../shaders/icicles_frost.wgsl");
const COMPOSITE_WGSL: &str = include_str!("../shaders/composite.wgsl");

const MAX_GPU_WINDOWS: usize = 256;
const SPAWN_RING_CAPACITY: u32 = 2048;
const FLOOR_OWNER_ID: u32 = 0xFFFF_FFFF;
const DELTA_REMOVED: u32 = 1;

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
    pub _pad_u1: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
pub struct GpuWindowRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
    pub owner_id: u32,
    pub flags: u32,
    pub _pad0: u32,
    pub _pad1: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
pub struct GpuWindowDelta {
    pub owner_id: u32,
    pub dx_cells: i32,
    pub dy_cells: i32,
    pub flags: u32,
    pub dx_px: f32,
    pub dy_px: f32,
    pub shake_intensity: f32,
    pub _pad0: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct MaskCell {
    pub owner_id: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct SnowCell {
    pub mass: f32,
    pub wetness: f32,
    pub owner_id: u32,
    pub flags: u32,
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

#[derive(Debug, Clone, Copy)]
pub struct TrackedWindowMotion {
    pub min_x: f32,
    pub min_y: f32,
    pub cell_x: i32,
    pub cell_y: i32,
    pub vel_x: f32,
    pub vel_y: f32,
}

/// Maps a 64-bit platform window ID into a non-reserved 32-bit GPU owner ID (`1..=0xFFFFFFFE`).
pub fn window_owner_id(id: u64) -> u32 {
    let mut mixed = ((id >> 32) as u32) ^ (id as u32) ^ 0x9E37_79B9;
    if mixed == 0 || mixed == FLOOR_OWNER_ID {
        mixed = 1;
    }
    mixed
}

/// Converts global `WindowRect`s into sorted monitor-local physical `GpuWindowRect`s.
pub fn build_monitor_windows(monitor: &MonitorInfo, windows: &[WindowRect]) -> Vec<GpuWindowRect> {
    let scale = monitor.scale_factor.max(0.25);
    let mon_w = monitor.width.max(1) as f32;
    let mon_h = monitor.height.max(1) as f32;
    let mon_area = mon_w * mon_h;

    let mut visible: Vec<&WindowRect> = windows
        .iter()
        .filter(|w| !w.is_minimized && w.width > 0 && w.height > 0)
        .filter(|w| !is_own_overlay_class(&w.app_class))
        .collect();

    visible.sort_by_key(|w| w.z_order);

    let mut out = Vec::with_capacity(visible.len().min(MAX_GPU_WINDOWS));
    for w in visible {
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

        out.push(GpuWindowRect {
            min_x,
            min_y,
            max_x,
            max_y,
            owner_id: window_owner_id(w.id),
            flags,
            _pad0: 0,
            _pad1: 0,
        });

        if out.len() >= MAX_GPU_WINDOWS {
            break;
        }
    }

    out
}

/// Computes single-frame per-window movement/shake/removal deltas for snow advection and shedding.
pub fn compute_window_deltas(
    prev: &mut HashMap<u32, TrackedWindowMotion>,
    current: &[GpuWindowRect],
    cell_px: f32,
    scale_factor: f32,
    dt_secs: f32,
    shake_sensitivity: f32,
) -> Vec<GpuWindowDelta> {
    let dt = dt_secs.max(0.008);
    let cell_px = cell_px.max(1.0);
    let scale = scale_factor.max(0.25);

    let mut next_map = HashMap::with_capacity(current.len());
    let mut deltas = Vec::with_capacity(current.len() + 4);

    for w in current {
        let cell_x = (w.min_x / cell_px).round() as i32;
        let cell_y = (w.min_y / cell_px).round() as i32;

        if let Some(old) = prev.remove(&w.owner_id) {
            let dx_px = w.min_x - old.min_x;
            let dy_px = w.min_y - old.min_y;
            let dx_cells = cell_x - old.cell_x;
            let dy_cells = cell_y - old.cell_y;

            let vel_x = dx_px / dt;
            let vel_y = dy_px / dt;
            let dvx = vel_x - old.vel_x;
            let dvy = vel_y - old.vel_y;
            let accel = (dvx * dvx + dvy * dvy).sqrt() / dt;
            let speed = (vel_x * vel_x + vel_y * vel_y).sqrt();

            let shake_intensity = if dx_px.abs() > 0.5 || dy_px.abs() > 0.5 {
                ((accel / (18_000.0 * scale)) + (speed / (2_600.0 * scale))) * shake_sensitivity
            } else {
                0.0
            };

            if dx_cells != 0 || dy_cells != 0 || shake_intensity > 0.5 || dx_px.abs() > 0.5 || dy_px.abs() > 0.5 {
                deltas.push(GpuWindowDelta {
                    owner_id: w.owner_id,
                    dx_cells,
                    dy_cells,
                    flags: 0,
                    dx_px,
                    dy_px,
                    shake_intensity,
                    _pad0: 0,
                });
            }

            next_map.insert(
                w.owner_id,
                TrackedWindowMotion {
                    min_x: w.min_x,
                    min_y: w.min_y,
                    cell_x,
                    cell_y,
                    vel_x,
                    vel_y,
                },
            );
        } else {
            next_map.insert(
                w.owner_id,
                TrackedWindowMotion {
                    min_x: w.min_x,
                    min_y: w.min_y,
                    cell_x,
                    cell_y,
                    vel_x: 0.0,
                    vel_y: 0.0,
                },
            );
        }
    }

    // Any remaining entries in `prev` were closed, hidden, or moved off this monitor.
    for (removed_id, _) in prev.drain() {
        deltas.push(GpuWindowDelta {
            owner_id: removed_id,
            dx_cells: 0,
            dy_cells: 0,
            flags: DELTA_REMOVED,
            dx_px: 0.0,
            dy_px: 0.0,
            shake_intensity: 0.0,
            _pad0: 0,
        });
        if deltas.len() >= MAX_GPU_WINDOWS {
            break;
        }
    }

    *prev = next_map;
    deltas.truncate(MAX_GPU_WINDOWS);
    deltas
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
    grid_w: u32,
    grid_h: u32,
    cell_px: u32,
    particle_cap: u32,
    uniform_buf: Buffer,
    window_buf: Buffer,
    delta_buf: Buffer,
    particle_buf: Buffer,
    _mask_buf: Buffer,
    _snow_a_buf: Buffer,
    _snow_b_buf: Buffer,
    _deposit_buf: Buffer,
    _icicle_buf: Buffer,
    _spawn_ctrl_buf: Buffer,
    _spawn_ring_buf: Buffer,
    mask_bg: BindGroup,
    particles_bg: [BindGroup; 2],
    snow_grid_bg: [BindGroup; 2],
    icicles_compute_bg: BindGroup,
    icicles_render_bg: BindGroup,
    composite_bg: [BindGroup; 2],
}

/// Per-monitor GPU compute + render pipeline for Milestone 4 snow, drifts, icicles, frost, and fog.
pub struct SnowMonitorScene {
    mask_bgl: BindGroupLayout,
    particles_bgl: BindGroupLayout,
    snow_grid_bgl: BindGroupLayout,
    icicles_compute_bgl: BindGroupLayout,
    icicles_render_bgl: BindGroupLayout,
    composite_bgl: BindGroupLayout,
    mask_pipeline: ComputePipeline,
    particles_pipeline: ComputePipeline,
    snow_grid_pipeline: ComputePipeline,
    icicles_compute_pipeline: ComputePipeline,
    icicles_render_pipeline: RenderPipeline,
    frost_render_pipeline: RenderPipeline,
    atmosphere_pipeline: RenderPipeline,
    drifts_pipeline: RenderPipeline,
    flakes_pipeline: RenderPipeline,
    resources: Option<SnowGpuResources>,
    prev_windows: HashMap<u32, TrackedWindowMotion>,
    ping_pong: usize,
    elapsed_time: f32,
    frame_counter: u32,
    last_revision: u64,
    last_window_count: u32,
    active_particles: u32,
    cached_hour: f32,
    last_hour_check: Instant,
    prev_cursor_local: Option<[f32; 2]>,
    last_distinct_cursor: Option<[f32; 2]>,
    cursor_stale_secs: f32,
    smoothed_cursor_vel: [f32; 2],
}

impl SnowMonitorScene {
    /// Compiles all WGSL compute and render pipelines for the given swapchain format.
    pub fn new(device: &Device, surface_format: TextureFormat) -> Self {
        let mask_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-window-mask-wgsl"),
            source: ShaderSource::Wgsl(WINDOW_MASK_WGSL.into()),
        });
        let particles_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-particles-wgsl"),
            source: ShaderSource::Wgsl(PARTICLES_WGSL.into()),
        });
        let snow_grid_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-grid-wgsl"),
            source: ShaderSource::Wgsl(SNOW_GRID_WGSL.into()),
        });
        let icicles_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-icicles-frost-wgsl"),
            source: ShaderSource::Wgsl(ICICLES_FROST_WGSL.into()),
        });
        let composite_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-composite-wgsl"),
            source: ShaderSource::Wgsl(COMPOSITE_WGSL.into()),
        });

        let mask_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-mask-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE),
                storage_entry(1, ShaderStages::COMPUTE, true),
                storage_entry(2, ShaderStages::COMPUTE, false),
            ],
        });
        let particles_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-particles-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE),
                storage_entry(1, ShaderStages::COMPUTE, false),
                storage_entry(2, ShaderStages::COMPUTE, true),
                storage_entry(3, ShaderStages::COMPUTE, true),
                storage_entry(4, ShaderStages::COMPUTE, false),
                storage_entry(5, ShaderStages::COMPUTE, false),
                storage_entry(6, ShaderStages::COMPUTE, true),
            ],
        });
        let snow_grid_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-grid-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE),
                storage_entry(1, ShaderStages::COMPUTE, true),
                storage_entry(2, ShaderStages::COMPUTE, true),
                storage_entry(3, ShaderStages::COMPUTE, false),
                storage_entry(4, ShaderStages::COMPUTE, false),
                storage_entry(5, ShaderStages::COMPUTE, true),
                storage_entry(6, ShaderStages::COMPUTE, false),
                storage_entry(7, ShaderStages::COMPUTE, false),
            ],
        });
        let icicles_compute_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-icicles-compute-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE),
                storage_entry(1, ShaderStages::COMPUTE, true),
                storage_entry(2, ShaderStages::COMPUTE, false),
                storage_entry(3, ShaderStages::COMPUTE, true),
                storage_entry(4, ShaderStages::COMPUTE, false),
                storage_entry(5, ShaderStages::COMPUTE, false),
            ],
        });
        let icicles_render_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-icicles-render-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::VERTEX_FRAGMENT),
                storage_entry(1, ShaderStages::FRAGMENT, true),
                storage_entry(6, ShaderStages::FRAGMENT, true),
            ],
        });
        let composite_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-composite-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::VERTEX_FRAGMENT),
                storage_entry(1, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(2, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(3, ShaderStages::VERTEX_FRAGMENT, true),
            ],
        });

        let mask_pipeline = create_compute_pipeline(
            device,
            "snow-mask-pipeline",
            &mask_bgl,
            &mask_mod,
            "main",
        );
        let particles_pipeline = create_compute_pipeline(
            device,
            "snow-particles-pipeline",
            &particles_bgl,
            &particles_mod,
            "main",
        );
        let snow_grid_pipeline = create_compute_pipeline(
            device,
            "snow-grid-pipeline",
            &snow_grid_bgl,
            &snow_grid_mod,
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
        );
        let frost_render_pipeline = create_render_pipeline(
            device,
            "snow-frost-render-pipeline",
            &icicles_render_bgl,
            &icicles_mod,
            "vs_fullscreen",
            "fs_frost",
            surface_format,
        );
        let atmosphere_pipeline = create_render_pipeline(
            device,
            "snow-atmosphere-pipeline",
            &composite_bgl,
            &composite_mod,
            "vs_drifts",
            "fs_atmosphere",
            surface_format,
        );
        let drifts_pipeline = create_render_pipeline(
            device,
            "snow-drifts-pipeline",
            &composite_bgl,
            &composite_mod,
            "vs_drifts",
            "fs_drifts",
            surface_format,
        );
        let flakes_pipeline = create_render_pipeline(
            device,
            "snow-flakes-pipeline",
            &composite_bgl,
            &composite_mod,
            "vs_flakes",
            "fs_flakes",
            surface_format,
        );

        Self {
            mask_bgl,
            particles_bgl,
            snow_grid_bgl,
            icicles_compute_bgl,
            icicles_render_bgl,
            composite_bgl,
            mask_pipeline,
            particles_pipeline,
            snow_grid_pipeline,
            icicles_compute_pipeline,
            icicles_render_pipeline,
            frost_render_pipeline,
            atmosphere_pipeline,
            drifts_pipeline,
            flakes_pipeline,
            resources: None,
            prev_windows: HashMap::new(),
            ping_pong: 0,
            elapsed_time: 0.0,
            frame_counter: 1,
            last_revision: u64::MAX,
            last_window_count: 0,
            active_particles: 0,
            cached_hour: local_hour_of_day(),
            last_hour_check: Instant::now(),
            prev_cursor_local: None,
            last_distinct_cursor: None,
            cursor_stale_secs: 0.0,
            smoothed_cursor_vel: [0.0, 0.0],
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
        let cell_px = cell_px.clamp(1, 16);
        let grid_w = width.max(1).div_ceil(cell_px).max(1);
        let grid_h = height.max(1).div_ceil(cell_px).max(1);
        let target_cap = needed_particles.max(1024);

        let needs_rebuild = match &self.resources {
            None => true,
            Some(res) => {
                res.grid_w != grid_w
                    || res.grid_h != grid_h
                    || res.cell_px != cell_px
                    || res.particle_cap < target_cap
            }
        };

        if !needs_rebuild {
            return;
        }

        let grid_cells = (grid_w as usize) * (grid_h as usize);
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

        let snow_a_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-grid-a"),
            size: (grid_cells * std::mem::size_of::<SnowCell>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let snow_b_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-grid-b"),
            size: (grid_cells * std::mem::size_of::<SnowCell>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let deposit_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-deposit-grid"),
            size: (grid_cells * std::mem::size_of::<u32>()) as u64,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let icicle_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-icicle-grid"),
            size: (grid_cells * std::mem::size_of::<IcicleCell>()) as u64,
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

        let particles_bg = [
            make_particles_bg(
                device,
                &self.particles_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &snow_a_buf,
                &deposit_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
            make_particles_bg(
                device,
                &self.particles_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &snow_b_buf,
                &deposit_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
        ];

        let snow_grid_bg = [
            make_snow_grid_bg(
                device,
                &self.snow_grid_bgl,
                &uniform_buf,
                &mask_buf,
                &snow_a_buf,
                &snow_b_buf,
                &deposit_buf,
                &delta_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
            make_snow_grid_bg(
                device,
                &self.snow_grid_bgl,
                &uniform_buf,
                &mask_buf,
                &snow_b_buf,
                &snow_a_buf,
                &deposit_buf,
                &delta_buf,
                &spawn_ctrl_buf,
                &spawn_ring_buf,
            ),
        ];

        let icicles_compute_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("snow-icicles-compute-bg"),
            layout: &self.icicles_compute_bgl,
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
                    resource: icicle_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: delta_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: spawn_ctrl_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: spawn_ring_buf.as_entire_binding(),
                },
            ],
        });

        let icicles_render_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("snow-icicles-render-bg"),
            layout: &self.icicles_render_bgl,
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
                    binding: 6,
                    resource: icicle_buf.as_entire_binding(),
                },
            ],
        });

        let composite_bg = [
            make_composite_bg(
                device,
                &self.composite_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &snow_a_buf,
            ),
            make_composite_bg(
                device,
                &self.composite_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &snow_b_buf,
            ),
        ];

        tracing::debug!(
            grid_w,
            grid_h,
            cell_px,
            particle_cap,
            "Allocated Milestone 4 GPU snow & winter effects buffers"
        );

        self.resources = Some(SnowGpuResources {
            grid_w,
            grid_h,
            cell_px,
            particle_cap,
            uniform_buf,
            window_buf,
            delta_buf,
            particle_buf,
            _mask_buf: mask_buf,
            _snow_a_buf: snow_a_buf,
            _snow_b_buf: snow_b_buf,
            _deposit_buf: deposit_buf,
            _icicle_buf: icicle_buf,
            _spawn_ctrl_buf: spawn_ctrl_buf,
            _spawn_ring_buf: spawn_ring_buf,
            mask_bg,
            particles_bg,
            snow_grid_bg,
            icicles_compute_bg,
            icicles_render_bg,
            composite_bg,
        });
        self.ping_pong = 0;
        self.last_revision = u64::MAX;
        self.prev_windows.clear();
    }
}

impl OverlaySceneRenderer for SnowMonitorScene {
    fn prepare_and_simulate(&mut self, ctx: &mut SceneRenderContext<'_>) {
        let cfg = &ctx.state.config;
        let max_for_preset = cfg.quality.max_particles_per_monitor;
        let active_particles = ((max_for_preset as f32) * cfg.snow.intensity.clamp(0.0, 2.0))
            .round()
            .clamp(0.0, max_for_preset as f32) as u32;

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

        if self.last_hour_check.elapsed().as_secs() >= 5 {
            self.cached_hour = local_hour_of_day();
            self.last_hour_check = Instant::now();
        }

        let mut mask_dirty = false;
        let mut delta_count = 0u32;

        if self.last_revision != ctx.state.revision {
            let gpu_windows = build_monitor_windows(ctx.monitor, &ctx.state.windows);
            self.last_window_count = gpu_windows.len() as u32;
            if !gpu_windows.is_empty() {
                ctx.queue.write_buffer(
                    &res.window_buf,
                    0,
                    bytemuck::cast_slice(&gpu_windows),
                );
            }

            let deltas = compute_window_deltas(
                &mut self.prev_windows,
                &gpu_windows,
                res.cell_px as f32,
                ctx.monitor.scale_factor,
                ctx.dt_secs,
                cfg.snow.window_shake_sensitivity,
            );
            delta_count = deltas.len() as u32;
            if !deltas.is_empty() {
                ctx.queue
                    .write_buffer(&res.delta_buf, 0, bytemuck::cast_slice(&deltas));
            }

            self.last_revision = ctx.state.revision;
            mask_dirty = true;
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
        let wind = wind_vector(cfg.snow.wind_direction_deg, cfg.snow.wind_strength);

        let icicles_on = cfg.atmosphere.icicles_enabled && cfg.quality.icicles_enabled;
        let frost_on = cfg.atmosphere.frost_enabled && cfg.quality.frost_enabled;
        let tod_tint = if cfg.atmosphere.time_of_day_tint && cfg.quality.time_of_day_tint_enabled {
            0.85
        } else {
            0.0
        };

        let uniforms = SimUniforms {
            screen_size: [ctx.monitor.width.max(1) as f32, ctx.monitor.height.max(1) as f32],
            grid_size: [res.grid_w, res.grid_h],
            cell_px: res.cell_px as f32,
            scale_factor: scale,
            dt: ctx.dt_secs,
            time: self.elapsed_time,
            wind_vec: [wind.x, wind.y],
            gustiness: cfg.snow.gustiness,
            turbulence_octaves: cfg.quality.wind_turbulence_octaves,
            active_particles: self.active_particles,
            window_count: self.last_window_count,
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
            _pad_u1: 0,
        };
        ctx.queue
            .write_buffer(&res.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let read_idx = self.ping_pong;
        let gx_groups = res.grid_w.div_ceil(8);
        let gy_groups = res.grid_h.div_ceil(8);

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

            if self.active_particles > 0 {
                cpass.set_pipeline(&self.particles_pipeline);
                cpass.set_bind_group(0, &res.particles_bg[read_idx], &[]);
                cpass.dispatch_workgroups(self.active_particles.div_ceil(64), 1, 1);
            }

            cpass.set_pipeline(&self.snow_grid_pipeline);
            cpass.set_bind_group(0, &res.snow_grid_bg[read_idx], &[]);
            cpass.dispatch_workgroups(gx_groups, gy_groups, 1);

            if icicles_on || mask_dirty {
                cpass.set_pipeline(&self.icicles_compute_pipeline);
                cpass.set_bind_group(0, &res.icicles_compute_bg, &[]);
                cpass.dispatch_workgroups(gx_groups, gy_groups, 1);
            }
        }

        self.ping_pong = read_idx ^ 1;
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
        let bg = &res.composite_bg[self.ping_pong];

        if cfg.quality.fog_blizzard_level > 0 && cfg.atmosphere.fog_blizzard_intensity > 0.005 {
            pass.set_pipeline(&self.atmosphere_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        }

        pass.set_pipeline(&self.drifts_pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);

        if cfg.atmosphere.frost_enabled
            && cfg.quality.frost_enabled
            && cfg.quality.frost_detail_level > 0
            && cfg.atmosphere.frost_density > 0.005
        {
            pass.set_pipeline(&self.frost_render_pipeline);
            pass.set_bind_group(0, &res.icicles_render_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        if cfg.atmosphere.icicles_enabled && cfg.quality.icicles_enabled && cfg.quality.icicles_detail_level > 0 {
            pass.set_pipeline(&self.icicles_render_pipeline);
            pass.set_bind_group(0, &res.icicles_render_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        if self.active_particles > 0 {
            pass.set_pipeline(&self.flakes_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..6, 0..self.active_particles);
        }
    }
}

fn uniform_entry(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(std::mem::size_of::<SimUniforms>() as u64),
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

fn create_render_pipeline(
    device: &Device,
    label: &str,
    bgl: &BindGroupLayout,
    module: &wgpu::ShaderModule,
    vs_entry: &str,
    fs_entry: &str,
    surface_format: TextureFormat,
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
                blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
fn make_particles_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    particle_buf: &Buffer,
    mask_buf: &Buffer,
    snow_buf: &Buffer,
    deposit_buf: &Buffer,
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
                resource: snow_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: deposit_buf.as_entire_binding(),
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
fn make_snow_grid_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    mask_buf: &Buffer,
    snow_in: &Buffer,
    snow_out: &Buffer,
    deposit_buf: &Buffer,
    delta_buf: &Buffer,
    spawn_ctrl_buf: &Buffer,
    spawn_ring_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow-grid-bg"),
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
                resource: snow_in.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: snow_out.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: deposit_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: delta_buf.as_entire_binding(),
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

fn make_composite_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    particle_buf: &Buffer,
    mask_buf: &Buffer,
    snow_buf: &Buffer,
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
                resource: snow_buf.as_entire_binding(),
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_struct_sizes_match_wgsl_layouts() {
        assert_eq!(std::mem::size_of::<SimUniforms>(), 192);
        assert_eq!(std::mem::size_of::<GpuWindowRect>(), 32);
        assert_eq!(std::mem::size_of::<GpuWindowDelta>(), 32);
        assert_eq!(std::mem::size_of::<MaskCell>(), 8);
        assert_eq!(std::mem::size_of::<SnowCell>(), 16);
        assert_eq!(std::mem::size_of::<IcicleCell>(), 16);
        assert_eq!(std::mem::size_of::<Particle>(), 48);
        assert_eq!(std::mem::size_of::<SpawnParticle>(), 32);
        assert_eq!(std::mem::size_of::<SpawnCtrl>(), 8);
    }

    #[test]
    fn wgsl_shaders_parse_and_validate_cleanly() {
        for (name, src) in [
            ("window_mask.wgsl", WINDOW_MASK_WGSL),
            ("particles.wgsl", PARTICLES_WGSL),
            ("snow_grid.wgsl", SNOW_GRID_WGSL),
            ("icicles_frost.wgsl", ICICLES_FROST_WGSL),
            ("composite.wgsl", COMPOSITE_WGSL),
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
                is_minimized: false,
                is_fullscreen: false,
                is_desktop_or_panel: false,
                app_class: "firefox".into(),
            },
            WindowRect {
                id: 11,
                x: 1920,
                y: 0,
                width: 1366,
                height: 768,
                z_order: 0,
                is_minimized: false,
                is_fullscreen: false,
                is_desktop_or_panel: true,
                app_class: "plasmashell".into(),
            },
            WindowRect {
                id: 12,
                x: 2020,
                y: 100,
                width: 600,
                height: 400,
                z_order: 2,
                is_minimized: false,
                is_fullscreen: false,
                is_desktop_or_panel: false,
                app_class: "org.kde.konsole".into(),
            },
        ];

        let gpu_wins = build_monitor_windows(&m2, &wins);
        assert_eq!(gpu_wins.len(), 1);
        assert!((gpu_wins[0].min_x - 100.0).abs() < 1e-4);
        assert!((gpu_wins[0].min_y - 100.0).abs() < 1e-4);
        assert!((gpu_wins[0].max_x - 700.0).abs() < 1e-4);
    }

    #[test]
    fn compute_window_deltas_detects_move_shake_and_close() {
        let mut prev = HashMap::new();
        let w1 = GpuWindowRect {
            min_x: 100.0,
            min_y: 100.0,
            max_x: 500.0,
            max_y: 400.0,
            owner_id: 42,
            flags: 0,
            _pad0: 0,
            _pad1: 0,
        };
        let d0 = compute_window_deltas(&mut prev, &[w1], 3.0, 1.0, 0.016, 1.0);
        assert!(d0.is_empty());

        // Move sharply by 120 px in 16 ms -> triggers non-zero cell shift + shake
        let mut w1_moved = w1;
        w1_moved.min_x = 220.0;
        w1_moved.max_x = 620.0;
        let d1 = compute_window_deltas(&mut prev, &[w1_moved], 3.0, 1.0, 0.016, 1.0);
        assert_eq!(d1.len(), 1);
        assert_eq!(d1[0].dx_cells, 40);
        assert!(d1[0].shake_intensity > 1.0);

        // Window disappears -> DELTA_REMOVED emitted
        let d2 = compute_window_deltas(&mut prev, &[], 3.0, 1.0, 0.016, 1.0);
        assert_eq!(d2.len(), 1);
        assert_eq!(d2[0].owner_id, 42);
        assert_eq!(d2[0].flags & DELTA_REMOVED, DELTA_REMOVED);
    }
}
