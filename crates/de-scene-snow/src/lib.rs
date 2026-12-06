//! GPU-accelerated Snow (`SnowLayer` 1D window ledges + particles + icicles + frost)
//! and Rain (`RainSim` streaks + ballistic splashes + offscreen wet-glass droplets).

pub mod click_effects;
pub mod condensation;
pub mod corner_frost;
pub mod desktop_ice;
pub mod garland;
pub mod icicles;
pub mod ledge;
pub mod liquid_glass;
pub mod rain;
pub mod snowball;

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bytemuck::{Pod, Zeroable};
use de_core::math::wind_vector;
use de_core::policy::is_own_overlay_class;
use de_core::presets::DriftSmoothing;
use de_core::types::{
    LiquidGlassMode, MonitorInfo, SoundEvent, SoundEventKind, WindowRect,
};
use de_render::{OverlaySceneRenderer, PaceHint, SceneRenderContext, SharedSceneState};
use glam::Vec2;
use wgpu::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, BlendComponent,
    BlendFactor, BlendOperation, BlendState, Buffer, BufferBindingType, BufferDescriptor,
    BufferUsages, Color, ColorTargetState, ColorWrites, CompositeAlphaMode, ComputePipeline,
    ComputePipelineDescriptor, Device, Extent3d, FilterMode, FragmentState, LoadOp, MapMode,
    Operations, PipelineLayoutDescriptor, PrimitiveState, RenderPass, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderModuleDescriptor, ShaderSource, ShaderStages, StoreOp,
    TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureDescriptor, TextureDimension,
    TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor,
    TextureViewDimension, VertexState,
};

use click_effects::{ClickDriftSurface, ClickEffectsSim};
use condensation::{
    CONDENSATION_WGSL, CondensationCursor, CondensationSim, CondensationUniforms,
    CondensationWipeTrail, zone_mode_u32,
};
use corner_frost::{CornerFrostCursor, CornerFrostParams, CornerFrostSim, GpuCornerFrostUniforms};
use desktop_ice::{
    DesktopIceCursor, DesktopIceMaterial, DesktopIceSim, DesktopIceUniforms, desktop_ice_style_id,
};
use garland::{GarlandSim, GarlandUniforms, GpuBulbInstance, GpuWireVertex};
use icicles::{
    GpuDebrisInstance, GpuDropInstance, GpuIcicleInstance, IciclePassUniforms, IcicleState,
    IciclesConfig, IciclesSim, LightSample,
};
use liquid_glass::{BackdropPyramid, GpuGlassUniforms, OverlayMaskViews};
use rain::{ExternalGlassDrop, GpuRainUniforms};
use snowball::{GpuSnowballImpulse, LEDGE_SUMMARY_WORDS, MAX_SNOWBALL_IMPULSES, SnowPresenceCache};

pub use ledge::{
    FLOOR_OWNER_ID, GpuLedgeMeta, GpuWindowDelta, GpuWindowRect, LedgeTracker, MAX_LEDGE_COLS,
    MAX_LEDGE_SLOTS, window_owner_id,
};
pub use liquid_glass::GpuGlassUniforms as GlassUniforms;
pub use rain::{GpuGlassBlob, GpuRainStreak, GpuRainUniforms as RainUniforms, RainSim};
pub use snowball::{GpuSnowballSprite, SnowballSim};

const WINDOW_MASK_WGSL: &str = include_str!("../shaders/window_mask.wgsl");
const LEDGE_SIM_WGSL: &str = include_str!("../shaders/ledge_sim.wgsl");
const SLAB_SIM_WGSL: &str = include_str!("../shaders/slab_sim.wgsl");
const SLAB_RENDER_WGSL: &str = include_str!("../shaders/slab_render.wgsl");
const PARTICLES_WGSL: &str = include_str!("../shaders/particles.wgsl");
const COMPOSITE_WGSL: &str = include_str!("../shaders/composite.wgsl");
const RAIN_STREAKS_WGSL: &str = include_str!("../shaders/rain_streaks.wgsl");
const RAIN_GLASS_WGSL: &str = include_str!("../shaders/rain_glass.wgsl");
const SNOWBALL_WGSL: &str = include_str!("../shaders/snowball.wgsl");
const GARLAND_WGSL: &str = include_str!("../shaders/garland.wgsl");
const ICICLES_NEW_WGSL: &str = include_str!("../shaders/icicles_new.wgsl");
const CORNER_FROST_WGSL: &str = include_str!("../shaders/corner_frost.wgsl");
const CLICK_PARTICLES_WGSL: &str = include_str!("../shaders/click_particles.wgsl");
const DESKTOP_ICE_WGSL: &str = include_str!("../shaders/desktop_ice.wgsl");

const MAX_GPU_WINDOWS: usize = 256;
const MAX_SNOW_SLABS: usize = 2048;
const BURST_PARTICLE_SLOTS: u32 = 2048;
const SPAWN_RING_CAPACITY: u32 = 4096;
const MAX_RAIN_STREAKS: usize = 4096;
const MAX_GLASS_BLOBS: usize = 16384;
const GUST_SWEEP_SECS: f32 = 0.60;
/// Generous fixed capacities; counts are clamped before every upload/draw.
const MAX_GARLAND_WIRE: usize = 4096;
const MAX_GARLAND_BULBS: usize = 512;
const MAX_ICICLE_INSTANCES: usize = 4096;
const MAX_DROP_INSTANCES: usize = 64;
const MAX_DEBRIS_INSTANCES: usize = 1024;
const MAX_CLICK_INSTANCES: usize = click_effects::MAX_CLICK_PARTICLES;
const SNOW_SUMMARY_BYTES: u64 = (LEDGE_SUMMARY_WORDS * std::mem::size_of::<u32>()) as u64;
const SNOW_PRESENCE_READBACK_FRAMES: u32 = 4;

#[repr(C, align(16))]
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
    pub snow_style: u32,
    pub snow_shape: u32,
    pub garland_enabled: u32,
    pub bulb_count: u32,
    /// Monitor-local physical pixels; inactive when `click_puff_strength` is zero.
    pub click_puff_pos: [f32; 2],
    pub click_puff_strength: f32,
    pub weather_gust: f32,
    pub corner_frost_growth: f32,
    pub corner_frost_wide: u32,
    pub has_melt_map: u32,
    pub monitor_seed: f32,
    pub frost_height_px: f32,
    /// Primary pointer button held; suppresses drift brushing while dragging windows.
    pub left_down: u32,
    pub _pad: [u32; 2],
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
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default)]
pub struct GpuSnowSlab {
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub half_size: [f32; 2],
    pub mass: f32,
    pub angle: f32,
    pub ang_vel: f32,
    pub age: f32,
    pub seed: f32,
    pub alpha: f32,
    pub flags: u32,
    pub slope: f32,
    pub wetness: f32,
    pub _pad0: u32,
}

const SLAB_POOL_HEADER_BYTES: u64 = 16;
const SLAB_POOL_BYTES: u64 =
    SLAB_POOL_HEADER_BYTES + (MAX_SNOW_SLABS * std::mem::size_of::<GpuSnowSlab>()) as u64;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct SnowballUniforms {
    pub screen_size: [f32; 2],
    pub sprite_count: u32,
    pub premultiplied: u32,
}

/// Header for `ledge_sim.wgsl::cs_apply_snowball_impulses` (16 bytes).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Default)]
pub struct SnowballImpulseHeader {
    pub count: u32,
    pub _pad: [u32; 3],
}

/// Maps a settled click snowflake to a drift mass impulse (window top or floor).
fn click_deposit_impulse(
    monitor: &MonitorInfo,
    windows: &[WindowRect],
    deposit: click_effects::ClickSnowDeposit,
    scale: f32,
) -> Option<snowball::SnowballImpulse> {
    let global_x = deposit.x + monitor.x as f32;
    let global_y = deposit.y + monitor.y as f32;
    let target = windows
        .iter()
        .filter(|w| {
            !w.is_minimized
                && !w.is_on_other_desktop
                && !w.is_desktop_or_panel
                && !is_own_overlay_class(&w.app_class)
        })
        .filter(|w| {
            (w.y as f32 - global_y).abs() < 2.0
                && global_x >= w.x as f32
                && global_x <= w.x as f32 + w.width as f32
        })
        .max_by_key(|w| w.z_order);
    let floor_y = monitor.y as f32 + monitor.logical_height();
    if target.is_none() && (global_y - floor_y).abs() >= 2.0 {
        return None;
    }
    Some(snowball::SnowballImpulse {
        window_id: target.map(|w| w.id),
        world_x_phys: deposit.x * scale,
        radius_px: (deposit.radius * scale).max(1.0),
        delta_mass: deposit.amount * scale,
    })
}

/// Converts global `WindowRect`s into sorted monitor-local physical `GpuWindowRect`s.
pub fn build_monitor_windows(
    monitor: &MonitorInfo,
    windows: &[WindowRect],
    rounded_corners: bool,
    corner_radius_px: f32,
) -> Vec<GpuWindowRect> {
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
            corner_radius_px: if !rounded_corners
                || w.is_fullscreen
                || w.is_maximized
                || w.is_desktop_or_panel
            {
                0.0
            } else {
                let max_r = (w.width as f32 * 0.25).min(w.height as f32 * 0.25);
                corner_radius_px.clamp(0.0, max_r) * scale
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
    rain_field_scale_div: u32,
    rain_field_w: u32,
    rain_field_h: u32,
    backdrop_view_gen: u64,
    uniform_buf: Buffer,
    window_buf: Buffer,
    delta_buf: Buffer,
    ledge_meta_buf: Buffer,
    particle_buf: Buffer,
    mask_buf: Buffer,
    _ledge_a_buf: Buffer,
    _ledge_b_buf: Buffer,
    _ledge_deposit_buf: Buffer,
    _spawn_ctrl_buf: Buffer,
    _spawn_ring_buf: Buffer,
    _slab_pool_buf: Buffer,
    rain_uniform_buf: Buffer,
    rain_streak_buf: Buffer,
    glass_uniform_buf: Buffer,
    glass_blob_buf: Buffer,
    snowball_uniform_buf: Buffer,
    snowball_sprite_buf: Buffer,
    snowball_bg: BindGroup,
    garland_uniform_buf: Buffer,
    garland_wire_buf: Buffer,
    garland_bulb_buf: Buffer,
    garland_bg: BindGroup,
    icicles_uniform_buf: Buffer,
    icicle_instance_buf: Buffer,
    drop_instance_buf: Buffer,
    debris_instance_buf: Buffer,
    icicles_new_bg: BindGroup,
    corner_frost_uniform_buf: Buffer,
    corner_frost_bg: BindGroup,
    _corner_frost_tex: Texture,
    desktop_ice_uniform_buf: Buffer,
    desktop_ice_tex: Texture,
    desktop_ice_view: TextureView,
    desktop_ice_sampler: Sampler,
    desktop_ice_bg: BindGroup,
    desktop_ice_w: u32,
    desktop_ice_h: u32,
    condensation_uniform_buf: Buffer,
    condensation_tex: Texture,
    condensation_view: TextureView,
    condensation_sampler: Sampler,
    condensation_bg: BindGroup,
    condensation_w: u32,
    condensation_h: u32,
    click_uniform_buf: Buffer,
    click_particle_buf: Buffer,
    click_bg: BindGroup,
    snowball_impulse_buf: Buffer,
    snowball_header_buf: Buffer,
    snow_summary_buf: Buffer,
    snow_summary_staging: Buffer,
    snowball_impulse_bg: BindGroup,
    _rain_field_tex: Texture,
    rain_field_view: TextureView,
    rain_field_sampler: Sampler,
    mask_bg: BindGroup,
    ledge_sim_bg: [BindGroup; 2],
    ledge_edit_bg: [BindGroup; 2],
    slab_sim_bg: BindGroup,
    slab_render_bg: BindGroup,
    particles_bg: [BindGroup; 2],
    composite_bg: [BindGroup; 2],
    rain_streaks_bg: BindGroup,
    rain_field_bg: BindGroup,
    rain_glass_bg: BindGroup,
}

/// Per-monitor GPU compute + render pipeline for Snow (`SnowLayer` 1D ledges, icicles, frost,
/// sparkles, wallpaper tint), Rain (`RainSim` streaks, splashes, wet-glass droplets),
/// Condensation, Desktop Ice, and Liquid Glass optics.
pub struct SnowMonitorScene {
    mask_bgl: BindGroupLayout,
    ledge_sim_bgl: BindGroupLayout,
    ledge_edit_bgl: BindGroupLayout,
    slab_sim_bgl: BindGroupLayout,
    slab_render_bgl: BindGroupLayout,
    particles_bgl: BindGroupLayout,
    composite_bgl: BindGroupLayout,
    rain_streaks_bgl: BindGroupLayout,
    rain_field_bgl: BindGroupLayout,
    rain_glass_bgl: BindGroupLayout,
    snowball_bgl: BindGroupLayout,
    garland_bgl: BindGroupLayout,
    icicles_new_bgl: BindGroupLayout,
    corner_frost_bgl: BindGroupLayout,
    desktop_ice_bgl: BindGroupLayout,
    condensation_bgl: BindGroupLayout,
    click_particles_bgl: BindGroupLayout,
    snowball_impulse_bgl: BindGroupLayout,
    mask_pipeline: ComputePipeline,
    ledge_sim_pipeline: ComputePipeline,
    slab_sim_pipeline: ComputePipeline,
    particles_pipeline: ComputePipeline,
    snowball_impulse_pipeline: ComputePipeline,
    snow_summary_pipeline: ComputePipeline,
    garland_bulb_glow_pipeline: RenderPipeline,
    garland_wire_pipeline: RenderPipeline,
    garland_bulb_body_pipeline: RenderPipeline,
    icicle_pipeline: RenderPipeline,
    drop_pipeline: RenderPipeline,
    debris_pipeline: RenderPipeline,
    top_frost_pipeline: RenderPipeline,
    corner_frost_pipeline: RenderPipeline,
    desktop_ice_pipeline: RenderPipeline,
    desktop_ice_bake_pipeline: RenderPipeline,
    desktop_ice_material_bgl: BindGroupLayout,
    desktop_ice_material: Option<DesktopIceMaterial>,
    ice_below_windows: bool,
    desktop_ice_visible: bool,
    condensation_pipeline: RenderPipeline,
    click_particles_pipeline: RenderPipeline,
    atmosphere_pipeline: RenderPipeline,
    drifts_pipeline: RenderPipeline,
    slab_render_pipeline: RenderPipeline,
    flakes_pipeline: RenderPipeline,
    rain_streaks_pipeline: RenderPipeline,
    rain_field_pipeline: RenderPipeline,
    rain_glass_pipeline: RenderPipeline,
    snowball_pipeline: RenderPipeline,
    backdrop_pyramid: Option<BackdropPyramid>,
    resources: Option<SnowGpuResources>,
    ledge_tracker: LedgeTracker,
    rain_sim: RainSim,
    snowball_sim: SnowballSim,
    garland_sim: Option<GarlandSim>,
    icicles_sim: IciclesSim,
    corner_frost_sim: CornerFrostSim,
    desktop_ice_sim: DesktopIceSim,
    condensation_sim: CondensationSim,
    click_effects_sim: ClickEffectsSim,
    snowball_count: u32,
    garland_bulb_count: u32,
    garland_wire_count: u32,
    icicle_count: u32,
    drop_count: u32,
    debris_count: u32,
    click_count: u32,
    last_pickup_seq: Option<u64>,
    last_release_seq: Option<u64>,
    last_click_seq: u64,
    last_drop_icicles_seq: u64,
    last_regrow_icicles_seq: u64,
    last_clear_condensation_seq: u64,
    last_reset_desktop_ice_seq: u64,
    last_ice_sound_time: f32,
    presence_readback: Arc<Mutex<Option<[u32; LEDGE_SUMMARY_WORDS]>>>,
    presence_pending: Arc<AtomicBool>,
    presence_copy_queued: bool,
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
    slab_active_hold_secs: f32,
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
        let slab_sim_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-slab-sim-wgsl"),
            source: ShaderSource::Wgsl(SLAB_SIM_WGSL.into()),
        });
        let slab_render_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-slab-render-wgsl"),
            source: ShaderSource::Wgsl(SLAB_RENDER_WGSL.into()),
        });
        let particles_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("snow-particles-wgsl"),
            source: ShaderSource::Wgsl(PARTICLES_WGSL.into()),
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
        let garland_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("garland-wgsl"),
            source: ShaderSource::Wgsl(GARLAND_WGSL.into()),
        });
        let icicles_new_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("icicles-new-wgsl"),
            source: ShaderSource::Wgsl(ICICLES_NEW_WGSL.into()),
        });
        let corner_frost_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("corner-frost-wgsl"),
            source: ShaderSource::Wgsl(CORNER_FROST_WGSL.into()),
        });
        let desktop_ice_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("desktop-ice-wgsl"),
            source: ShaderSource::Wgsl(DESKTOP_ICE_WGSL.into()),
        });
        let condensation_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("condensation-wgsl"),
            source: ShaderSource::Wgsl(CONDENSATION_WGSL.into()),
        });
        let click_particles_mod = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("click-particles-wgsl"),
            source: ShaderSource::Wgsl(CLICK_PARTICLES_WGSL.into()),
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
                storage_entry(7, ShaderStages::COMPUTE, false),
            ],
        });
        let ledge_edit_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-ledge-edit-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE, std::mem::size_of::<SimUniforms>()),
                storage_entry(1, ShaderStages::COMPUTE, true),
                storage_entry(3, ShaderStages::COMPUTE, false),
            ],
        });
        let slab_sim_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-slab-sim-bgl"),
            entries: &[
                uniform_entry(0, ShaderStages::COMPUTE, std::mem::size_of::<SimUniforms>()),
                storage_entry(1, ShaderStages::COMPUTE, false),
                storage_entry(2, ShaderStages::COMPUTE, true),
                storage_entry(3, ShaderStages::COMPUTE, true),
                storage_entry(4, ShaderStages::COMPUTE, false),
            ],
        });
        let slab_render_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snow-slab-render-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<SimUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX, true),
                storage_entry(2, ShaderStages::FRAGMENT, true),
                storage_entry(3, ShaderStages::FRAGMENT, true),
                storage_entry(4, ShaderStages::FRAGMENT, true),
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
                storage_entry(5, ShaderStages::VERTEX_FRAGMENT, true),
            ],
        });
        let rain_streaks_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("rain-streaks-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<GpuRainUniforms>(),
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
                    std::mem::size_of::<GpuGlassUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX, true),
                storage_entry(2, ShaderStages::FRAGMENT, true),
            ],
        });
        let rain_glass_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("rain-glass-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<GpuGlassUniforms>(),
                ),
                texture_2d_entry(1, ShaderStages::FRAGMENT),
                sampler_entry(2, ShaderStages::FRAGMENT),
                texture_2d_entry(3, ShaderStages::FRAGMENT),
                storage_entry(4, ShaderStages::FRAGMENT, true),
                storage_entry(5, ShaderStages::FRAGMENT, true),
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
        let garland_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("garland-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<GarlandUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(2, ShaderStages::VERTEX_FRAGMENT, true),
            ],
        });
        let icicles_new_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("icicles-new-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<IciclePassUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(2, ShaderStages::VERTEX_FRAGMENT, true),
                storage_entry(3, ShaderStages::VERTEX_FRAGMENT, true),
            ],
        });
        let corner_frost_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("corner-frost-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<GpuCornerFrostUniforms>(),
                ),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let desktop_ice_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("desktop-ice-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<DesktopIceUniforms>(),
                ),
                storage_entry(1, ShaderStages::FRAGMENT, true),
                texture_2d_entry(2, ShaderStages::FRAGMENT),
                sampler_entry(3, ShaderStages::FRAGMENT),
                texture_2d_entry(4, ShaderStages::FRAGMENT),
                texture_2d_entry(5, ShaderStages::FRAGMENT),
                storage_entry(6, ShaderStages::FRAGMENT, true),
            ],
        });
        let condensation_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("condensation-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<CondensationUniforms>(),
                ),
                texture_2d_entry(1, ShaderStages::FRAGMENT),
                sampler_entry(2, ShaderStages::FRAGMENT),
                texture_2d_entry(3, ShaderStages::FRAGMENT),
                texture_2d_entry(4, ShaderStages::FRAGMENT),
                storage_entry(5, ShaderStages::FRAGMENT, true),
                storage_entry(6, ShaderStages::FRAGMENT, true),
            ],
        });
        let click_particles_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("click-particles-bgl"),
            entries: &[
                uniform_entry(
                    0,
                    ShaderStages::VERTEX_FRAGMENT,
                    std::mem::size_of::<click_effects::ClickUniforms>(),
                ),
                storage_entry(1, ShaderStages::VERTEX_FRAGMENT, true),
            ],
        });
        let snowball_impulse_bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("snowball-impulse-bgl"),
            entries: &[
                storage_entry(0, ShaderStages::COMPUTE, true),
                uniform_entry(
                    1,
                    ShaderStages::COMPUTE,
                    std::mem::size_of::<SnowballImpulseHeader>(),
                ),
                storage_entry(2, ShaderStages::COMPUTE, false),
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
        let slab_sim_pipeline = create_compute_pipeline(
            device,
            "snow-slab-sim-pipeline",
            &slab_sim_bgl,
            &slab_sim_mod,
            "main",
        );
        let particles_pipeline = create_compute_pipeline(
            device,
            "snow-particles-pipeline",
            &particles_bgl,
            &particles_mod,
            "main",
        );
        let snowball_impulse_pipeline = create_compute_pipeline2(
            device,
            "snowball-impulse-pipeline",
            &ledge_edit_bgl,
            &snowball_impulse_bgl,
            &ledge_sim_mod,
            "cs_apply_snowball_impulses",
        );
        let snow_summary_pipeline = create_compute_pipeline2(
            device,
            "snow-summary-pipeline",
            &ledge_edit_bgl,
            &snowball_impulse_bgl,
            &ledge_sim_mod,
            "cs_write_snow_summary",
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
        let slab_render_pipeline = create_render_pipeline(
            device,
            "snow-slab-render-pipeline",
            &slab_render_bgl,
            &slab_render_mod,
            "vs_slabs",
            "fs_slabs",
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
            "vs_fullscreen",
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
        let garland_bulb_glow_pipeline = create_render_pipeline(
            device,
            "garland-bulb-glow-pipeline",
            &garland_bgl,
            &garland_mod,
            "vs_bulb_glow",
            "fs_bulb_glow",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let garland_wire_pipeline = create_render_pipeline(
            device,
            "garland-wire-pipeline",
            &garland_bgl,
            &garland_mod,
            "vs_wire",
            "fs_wire",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let garland_bulb_body_pipeline = create_render_pipeline(
            device,
            "garland-bulb-body-pipeline",
            &garland_bgl,
            &garland_mod,
            "vs_bulb_body",
            "fs_bulb_body",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let icicle_pipeline = create_render_pipeline(
            device,
            "icicle-pipeline",
            &icicles_new_bgl,
            &icicles_new_mod,
            "vs_icicle",
            "fs_icicle",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let drop_pipeline = create_render_pipeline(
            device,
            "icicle-drop-pipeline",
            &icicles_new_bgl,
            &icicles_new_mod,
            "vs_drop",
            "fs_drop",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let debris_pipeline = create_render_pipeline(
            device,
            "icicle-debris-pipeline",
            &icicles_new_bgl,
            &icicles_new_mod,
            "vs_debris",
            "fs_debris",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let top_frost_pipeline = create_render_pipeline(
            device,
            "top-frost-pipeline",
            &corner_frost_bgl,
            &corner_frost_mod,
            "vs_top_frost",
            "fs_top_frost",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let corner_frost_pipeline = create_render_pipeline(
            device,
            "corner-frost-pipeline",
            &corner_frost_bgl,
            &corner_frost_mod,
            "vs_corner_frost",
            "fs_corner_frost",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let mut material_entry = texture_2d_entry(0, ShaderStages::FRAGMENT);
        if let BindingType::Texture { view_dimension, .. } = &mut material_entry.ty {
            *view_dimension = TextureViewDimension::D2Array;
        }
        let desktop_ice_material_bgl =
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("desktop-ice-material-bgl"),
                entries: &[material_entry],
            });
        let desktop_ice_pipeline = create_render_pipeline_with_targets(
            device,
            "desktop-ice-pipeline",
            &[Some(&desktop_ice_bgl), Some(&desktop_ice_material_bgl)],
            &desktop_ice_mod,
            "vs_ice",
            "fs_ice",
            &[Some(ColorTargetState {
                format: surface_format,
                blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: ColorWrites::ALL,
            })],
        );
        let desktop_ice_bake_pipeline = create_render_pipeline_with_targets(
            device,
            "desktop-ice-bake-pipeline",
            &[Some(&desktop_ice_bgl)],
            &desktop_ice_mod,
            "vs_ice",
            "fs_ice_material",
            &[const {
                Some(ColorTargetState {
                    format: DesktopIceMaterial::FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })
            }; 3],
        );
        let condensation_pipeline = create_render_pipeline(
            device,
            "condensation-pipeline",
            &condensation_bgl,
            &condensation_mod,
            "vs_fullscreen",
            "fs_condensation",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let click_particles_pipeline = create_render_pipeline(
            device,
            "click-particles-pipeline",
            &click_particles_bgl,
            &click_particles_mod,
            "vs_click_particle",
            "fs_click_particle",
            surface_format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );

        Self {
            mask_bgl,
            ledge_sim_bgl,
            ledge_edit_bgl,
            slab_sim_bgl,
            slab_render_bgl,
            particles_bgl,
            composite_bgl,
            rain_streaks_bgl,
            rain_field_bgl,
            rain_glass_bgl,
            snowball_bgl,
            garland_bgl,
            icicles_new_bgl,
            corner_frost_bgl,
            desktop_ice_bgl,
            condensation_bgl,
            click_particles_bgl,
            snowball_impulse_bgl,
            mask_pipeline,
            ledge_sim_pipeline,
            slab_sim_pipeline,
            particles_pipeline,
            snowball_impulse_pipeline,
            snow_summary_pipeline,
            garland_bulb_glow_pipeline,
            garland_wire_pipeline,
            garland_bulb_body_pipeline,
            icicle_pipeline,
            drop_pipeline,
            debris_pipeline,
            top_frost_pipeline,
            corner_frost_pipeline,
            desktop_ice_pipeline,
            desktop_ice_bake_pipeline,
            desktop_ice_material_bgl,
            desktop_ice_material: None,
            ice_below_windows: false,
            desktop_ice_visible: false,
            condensation_pipeline,
            click_particles_pipeline,
            atmosphere_pipeline,
            drifts_pipeline,
            slab_render_pipeline,
            flakes_pipeline,
            rain_streaks_pipeline,
            rain_field_pipeline,
            rain_glass_pipeline,
            snowball_pipeline,
            backdrop_pyramid: None,
            resources: None,
            ledge_tracker: LedgeTracker::new(),
            rain_sim: RainSim::new(0x51A7_900Du32),
            snowball_sim: SnowballSim::new(),
            garland_sim: None,
            icicles_sim: IciclesSim::new(),
            corner_frost_sim: CornerFrostSim::new(),
            desktop_ice_sim: DesktopIceSim::new(),
            condensation_sim: CondensationSim::new(),
            click_effects_sim: ClickEffectsSim::new(),
            snowball_count: 0,
            garland_bulb_count: 0,
            garland_wire_count: 0,
            icicle_count: 0,
            drop_count: 0,
            debris_count: 0,
            click_count: 0,
            last_pickup_seq: None,
            last_release_seq: None,
            last_click_seq: 0,
            last_drop_icicles_seq: 0,
            last_regrow_icicles_seq: 0,
            last_clear_condensation_seq: 0,
            last_reset_desktop_ice_seq: 0,
            last_ice_sound_time: -1.0,
            presence_readback: Arc::new(Mutex::new(None)),
            presence_pending: Arc::new(AtomicBool::new(false)),
            presence_copy_queued: false,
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
            slab_active_hold_secs: 0.0,
            prev_has_snow: None,
        }
    }

    pub fn set_ice_below_windows(&mut self) {
        self.ice_below_windows = true;
    }

    fn draw_desktop_ice(&self, pass: &mut RenderPass<'_>) {
        if self.desktop_ice_visible
            && let (Some(res), Some(material)) = (&self.resources, &self.desktop_ice_material)
        {
            pass.set_pipeline(&self.desktop_ice_pipeline);
            pass.set_bind_group(0, &res.desktop_ice_bg, &[]);
            pass.set_bind_group(1, &material.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_resources(
        &mut self,
        device: &Device,
        width: u32,
        height: u32,
        cell_px: u32,
        needed_particles: u32,
        glass_field_scale_div: u32,
        backdrop_sharp_view: &TextureView,
        backdrop_blur_view: &TextureView,
        backdrop_view_gen: u64,
    ) {
        let screen_w = width.max(1);
        let screen_h = height.max(1);
        let requested_cell_px = cell_px.clamp(1, 16);
        let limits = device.limits();
        let max_binding_bytes =
            limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        let cell_px =
            effective_mask_cell_px(screen_w, screen_h, requested_cell_px, max_binding_bytes);
        let grid_w = screen_w.div_ceil(cell_px).max(1);
        let grid_h = screen_h.div_ceil(cell_px).max(1);
        let target_cap = needed_particles.max(1024);
        let rain_field_scale_div = glass_field_scale_div.clamp(1, 4);
        let rain_field_w = (screen_w / rain_field_scale_div).max(1);
        let rain_field_h = (screen_h / rain_field_scale_div).max(1);
        let (desktop_ice_w, desktop_ice_h) = self.desktop_ice_sim.grid_size();
        let desktop_ice_w = desktop_ice_w.max(1);
        let desktop_ice_h = desktop_ice_h.max(1);
        let (condensation_w, condensation_h) = self.condensation_sim.grid_size();
        let condensation_w = condensation_w.max(1);
        let condensation_h = condensation_h.max(1);

        let needs_rebuild = match &self.resources {
            None => true,
            Some(res) => {
                res.screen_w != screen_w
                    || res.screen_h != screen_h
                    || res.grid_w != grid_w
                    || res.grid_h != grid_h
                    || res.cell_px != cell_px
                    || res.particle_cap < target_cap
                    || res.rain_field_scale_div != rain_field_scale_div
                    || res.desktop_ice_w != desktop_ice_w
                    || res.desktop_ice_h != desktop_ice_h
                    || res.condensation_w != condensation_w
                    || res.condensation_h != condensation_h
            }
        };

        if !needs_rebuild {
            if let Some(res) = self.resources.as_mut()
                && res.backdrop_view_gen != backdrop_view_gen
            {
                res.desktop_ice_bg = make_desktop_ice_bg(
                    device,
                    &self.desktop_ice_bgl,
                    &res.desktop_ice_uniform_buf,
                    &res.window_buf,
                    &res.desktop_ice_view,
                    &res.desktop_ice_sampler,
                    backdrop_sharp_view,
                    backdrop_blur_view,
                    &res.garland_bulb_buf,
                );
                res.condensation_bg = make_condensation_bg(
                    device,
                    &self.condensation_bgl,
                    &res.condensation_uniform_buf,
                    &res.condensation_view,
                    &res.condensation_sampler,
                    backdrop_sharp_view,
                    backdrop_blur_view,
                    &res.window_buf,
                    &res.garland_bulb_buf,
                );
                res.rain_glass_bg = make_rain_glass_bg(
                    device,
                    &self.rain_glass_bgl,
                    &res.glass_uniform_buf,
                    &res.rain_field_view,
                    &res.rain_field_sampler,
                    backdrop_sharp_view,
                    &res.mask_buf,
                    &res.garland_bulb_buf,
                );
                res.backdrop_view_gen = backdrop_view_gen;
            }
            return;
        }

        let grid_cells = (grid_w as usize) * (grid_h as usize);
        if cell_px != requested_cell_px {
            tracing::warn!(
                screen_w,
                screen_h,
                requested_cell_px,
                effective_cell_px = cell_px,
                max_binding_bytes,
                "Increased snow mask grid cell size to fit within GPU storage buffer binding limit"
            );
        }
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
            size: ((particle_cap + BURST_PARTICLE_SLOTS) as usize * std::mem::size_of::<Particle>())
                as u64,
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
        let slab_pool_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-slab-pool"),
            size: SLAB_POOL_BYTES,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let rain_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("rain-uniforms"),
            size: std::mem::size_of::<GpuRainUniforms>() as u64,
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
            size: std::mem::size_of::<GpuGlassUniforms>() as u64,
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
            size: (snowball::MAX_SNOWBALL_SPRITES * std::mem::size_of::<GpuSnowballSprite>())
                as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let garland_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("garland-uniforms"),
            size: std::mem::size_of::<GarlandUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let garland_wire_buf = device.create_buffer(&BufferDescriptor {
            label: Some("garland-wire"),
            size: (MAX_GARLAND_WIRE * std::mem::size_of::<GpuWireVertex>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let garland_bulb_buf = device.create_buffer(&BufferDescriptor {
            label: Some("garland-bulbs"),
            size: (MAX_GARLAND_BULBS * std::mem::size_of::<GpuBulbInstance>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let icicles_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("icicles-uniforms"),
            size: std::mem::size_of::<IciclePassUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let icicle_instance_buf = device.create_buffer(&BufferDescriptor {
            label: Some("icicle-instances"),
            size: (MAX_ICICLE_INSTANCES * std::mem::size_of::<GpuIcicleInstance>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let drop_instance_buf = device.create_buffer(&BufferDescriptor {
            label: Some("icicle-drops"),
            size: (MAX_DROP_INSTANCES * std::mem::size_of::<GpuDropInstance>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let debris_instance_buf = device.create_buffer(&BufferDescriptor {
            label: Some("icicle-debris"),
            size: (MAX_DEBRIS_INSTANCES * std::mem::size_of::<GpuDebrisInstance>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let corner_frost_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("corner-frost-uniforms"),
            size: std::mem::size_of::<GpuCornerFrostUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let corner_frost_tex = device.create_texture(&TextureDescriptor {
            label: Some("corner-frost-melt-atlas"),
            size: Extent3d {
                width: corner_frost::ATLAS_W as u32,
                height: corner_frost::ATLAS_H as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let corner_frost_view = corner_frost_tex.create_view(&TextureViewDescriptor::default());
        let corner_frost_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("corner-frost-sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let desktop_ice_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("desktop-ice-uniforms"),
            size: std::mem::size_of::<DesktopIceUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let desktop_ice_tex = device.create_texture(&TextureDescriptor {
            label: Some("desktop-ice-scratch"),
            size: Extent3d {
                width: desktop_ice_w,
                height: desktop_ice_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rg8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let desktop_ice_view = desktop_ice_tex.create_view(&TextureViewDescriptor::default());
        let desktop_ice_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("desktop-ice-sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let condensation_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("condensation-uniforms"),
            size: std::mem::size_of::<CondensationUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let condensation_tex = device.create_texture(&TextureDescriptor {
            label: Some("condensation-fog-map"),
            size: Extent3d {
                width: condensation_w,
                height: condensation_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rg8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let condensation_view = condensation_tex.create_view(&TextureViewDescriptor::default());
        let condensation_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("condensation-sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let click_uniform_buf = device.create_buffer(&BufferDescriptor {
            label: Some("click-uniforms"),
            size: std::mem::size_of::<click_effects::ClickUniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let click_particle_buf = device.create_buffer(&BufferDescriptor {
            label: Some("click-particles"),
            size: (MAX_CLICK_INSTANCES * std::mem::size_of::<click_effects::GpuClickParticle>())
                as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let snowball_impulse_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snowball-impulses"),
            size: (MAX_SNOWBALL_IMPULSES * std::mem::size_of::<GpuSnowballImpulse>()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let snowball_header_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snowball-impulse-header"),
            size: std::mem::size_of::<SnowballImpulseHeader>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let snow_summary_buf = device.create_buffer(&BufferDescriptor {
            label: Some("snow-presence-summary"),
            size: SNOW_SUMMARY_BYTES,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let snow_summary_staging = device.create_buffer(&BufferDescriptor {
            label: Some("snow-presence-staging"),
            size: SNOW_SUMMARY_BYTES,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let rain_field_tex = device.create_texture(&TextureDescriptor {
            label: Some("rain-liquid-glass-field"),
            size: Extent3d {
                width: rain_field_w,
                height: rain_field_h,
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
                &slab_pool_buf,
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
                &slab_pool_buf,
            ),
        ];

        let ledge_edit_bg = [
            make_ledge_edit_bg(
                device,
                &self.ledge_edit_bgl,
                &uniform_buf,
                &ledge_meta_buf,
                &ledge_b_buf,
            ),
            make_ledge_edit_bg(
                device,
                &self.ledge_edit_bgl,
                &uniform_buf,
                &ledge_meta_buf,
                &ledge_a_buf,
            ),
        ];

        let slab_sim_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("snow-slab-sim-bg"),
            layout: &self.slab_sim_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: slab_pool_buf.as_entire_binding(),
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
                    resource: ledge_deposit_buf.as_entire_binding(),
                },
            ],
        });

        let slab_render_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("snow-slab-render-bg"),
            layout: &self.slab_render_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: slab_pool_buf.as_entire_binding(),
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
                    resource: garland_bulb_buf.as_entire_binding(),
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

        let composite_bg = [
            make_composite_bg(
                device,
                &self.composite_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &ledge_meta_buf,
                &ledge_a_buf,
                &garland_bulb_buf,
            ),
            make_composite_bg(
                device,
                &self.composite_bgl,
                &uniform_buf,
                &particle_buf,
                &mask_buf,
                &ledge_meta_buf,
                &ledge_b_buf,
                &garland_bulb_buf,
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
                BindGroupEntry {
                    binding: 2,
                    resource: mask_buf.as_entire_binding(),
                },
            ],
        });

        let rain_glass_bg = make_rain_glass_bg(
            device,
            &self.rain_glass_bgl,
            &glass_uniform_buf,
            &rain_field_view,
            &rain_field_sampler,
            backdrop_sharp_view,
            &mask_buf,
            &garland_bulb_buf,
        );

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

        let garland_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("garland-bg"),
            layout: &self.garland_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: garland_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: garland_wire_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: garland_bulb_buf.as_entire_binding(),
                },
            ],
        });

        let icicles_new_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("icicles-new-bg"),
            layout: &self.icicles_new_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: icicles_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: icicle_instance_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: drop_instance_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: debris_instance_buf.as_entire_binding(),
                },
            ],
        });

        let corner_frost_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("corner-frost-bg"),
            layout: &self.corner_frost_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: corner_frost_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&corner_frost_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&corner_frost_sampler),
                },
            ],
        });

        let desktop_ice_bg = make_desktop_ice_bg(
            device,
            &self.desktop_ice_bgl,
            &desktop_ice_uniform_buf,
            &window_buf,
            &desktop_ice_view,
            &desktop_ice_sampler,
            backdrop_sharp_view,
            backdrop_blur_view,
            &garland_bulb_buf,
        );

        let condensation_bg = make_condensation_bg(
            device,
            &self.condensation_bgl,
            &condensation_uniform_buf,
            &condensation_view,
            &condensation_sampler,
            backdrop_sharp_view,
            backdrop_blur_view,
            &window_buf,
            &garland_bulb_buf,
        );

        let click_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("click-particles-bg"),
            layout: &self.click_particles_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: click_uniform_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: click_particle_buf.as_entire_binding(),
                },
            ],
        });

        let snowball_impulse_bg = device.create_bind_group(&BindGroupDescriptor {
            label: Some("snowball-impulse-bg"),
            layout: &self.snowball_impulse_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: snowball_impulse_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: snowball_header_buf.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: snow_summary_buf.as_entire_binding(),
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
            rain_field_scale_div,
            rain_field_w,
            rain_field_h,
            backdrop_view_gen,
            uniform_buf,
            window_buf,
            delta_buf,
            ledge_meta_buf,
            particle_buf,
            mask_buf,
            _ledge_a_buf: ledge_a_buf,
            _ledge_b_buf: ledge_b_buf,
            _ledge_deposit_buf: ledge_deposit_buf,
            _spawn_ctrl_buf: spawn_ctrl_buf,
            _spawn_ring_buf: spawn_ring_buf,
            _slab_pool_buf: slab_pool_buf,
            rain_uniform_buf,
            rain_streak_buf,
            glass_uniform_buf,
            glass_blob_buf,
            snowball_uniform_buf,
            snowball_sprite_buf,
            snowball_bg,
            garland_uniform_buf,
            garland_wire_buf,
            garland_bulb_buf,
            garland_bg,
            icicles_uniform_buf,
            icicle_instance_buf,
            drop_instance_buf,
            debris_instance_buf,
            icicles_new_bg,
            corner_frost_uniform_buf,
            corner_frost_bg,
            _corner_frost_tex: corner_frost_tex,
            desktop_ice_uniform_buf,
            desktop_ice_tex,
            desktop_ice_view,
            desktop_ice_sampler,
            desktop_ice_bg,
            desktop_ice_w,
            desktop_ice_h,
            condensation_uniform_buf,
            condensation_tex,
            condensation_view,
            condensation_sampler,
            condensation_bg,
            condensation_w,
            condensation_h,
            click_uniform_buf,
            click_particle_buf,
            click_bg,
            snowball_impulse_buf,
            snowball_header_buf,
            snow_summary_buf,
            snow_summary_staging,
            snowball_impulse_bg,
            _rain_field_tex: rain_field_tex,
            rain_field_view,
            rain_field_sampler,
            mask_bg,
            ledge_sim_bg,
            ledge_edit_bg,
            slab_sim_bg,
            slab_render_bg,
            particles_bg,
            composite_bg,
            rain_streaks_bg,
            rain_field_bg,
            rain_glass_bg,
        });
        self.ping_pong = 0;
        self.ledge_tracker.clear();
        self.desktop_ice_sim.mark_dirty();
        self.condensation_sim.mark_dirty();
    }
}

impl OverlaySceneRenderer for SnowMonitorScene {
    fn desired_pace(&self) -> PaceHint {
        let falling_icicle = self
            .icicles_sim
            .top_icicles()
            .iter()
            .any(|i| i.state == IcicleState::Falling)
            || self.icicles_sim.window_icicles().iter().any(|w| w.falling);
        if self.snowball_sim.is_active()
            || self.interactive_hold_secs > 0.0
            || self.gust_timer > 0.0
            || falling_icicle
            || self.corner_frost_sim.has_melt()
        {
            PaceHint::Interactive
        } else if self.lively_hold_secs > 0.0 || self.click_effects_sim.is_active() {
            PaceHint::Lively
        } else {
            PaceHint::Calm
        }
    }

    fn wallpaper_visible(&self) -> bool {
        self.ice_below_windows && self.desktop_ice_visible
    }

    fn render_wallpaper(&self, pass: &mut RenderPass<'_>) {
        self.draw_desktop_ice(pass);
    }

    fn prepare_and_simulate(&mut self, ctx: &mut SceneRenderContext<'_>) {
        let cfg = &ctx.state.config;
        let has_snow = cfg.scene.has_snow();
        let has_rain = cfg.scene.has_rain();
        let screen_icicles_on = cfg.atmosphere.icicles_enabled && cfg.quality.icicles_enabled;
        let window_icicles_on =
            cfg.atmosphere.window_icicles_enabled && cfg.quality.icicles_enabled;
        let icicles_on = screen_icicles_on || window_icicles_on;
        let frost_on = cfg.atmosphere.frost_enabled && cfg.quality.frost_enabled;
        let garland_on = cfg.garland.enabled;
        let click_on = cfg.click_effects.enabled;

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

        self.desktop_ice_sim.ensure_size(ctx.monitor);
        self.condensation_sim.ensure_size(ctx.monitor);

        // Sync Tier 2/3 Liquid Glass backdrop & Dual-Kawase blur pyramid (0 passes when cached).
        let backdrop_source = match cfg.liquid_glass.backdrop_mode {
            LiquidGlassMode::Procedural => None,
            LiquidGlassMode::Wallpaper => ctx.state.wallpaper_backdrop.as_ref(),
            LiquidGlassMode::LiveScreen => ctx
                .state
                .live_backdrops
                .get(&ctx.monitor.id)
                .or(ctx.state.wallpaper_backdrop.as_ref()),
        };
        let mut pyramid = self
            .backdrop_pyramid
            .take()
            .unwrap_or_else(|| BackdropPyramid::new(ctx.device, ctx.queue));
        let (has_backdrop, backdrop_is_live) = {
            let overlay_mask = OverlayMaskViews {
                rain_field: self
                    .resources
                    .as_ref()
                    .filter(|_| has_rain && self.glass_blob_count > 0)
                    .map(|r| &r.rain_field_view),
                condensation: self
                    .resources
                    .as_ref()
                    .filter(|_| cfg.condensation.enabled)
                    .map(|r| &r.condensation_view),
                dt_secs: ctx.dt_secs,
            };
            let views = pyramid.sync_and_blur_with_overlay_mask(
                ctx.device,
                ctx.queue,
                ctx.encoder,
                backdrop_source,
                cfg.quality.blur_pyramid_levels,
                cfg.liquid_glass.blur_strength,
                overlay_mask,
            );
            let has_bg = views.has_backdrop;
            let is_live = views.is_live;
            let (sharp_view, blur_view, _) = pyramid.current_views();
            let view_gen = pyramid.view_generation();
            self.ensure_resources(
                ctx.device,
                ctx.monitor.width,
                ctx.monitor.height,
                cfg.quality.grid_cell_size_px,
                max_for_preset,
                cfg.quality.glass_field_scale_div,
                sharp_view,
                blur_view,
                view_gen,
            );
            (has_bg, is_live)
        };
        self.backdrop_pyramid = Some(pyramid);

        let Some(res) = self.resources.as_ref() else {
            return;
        };

        // On macOS, `wgpu-hal` Metal reports `PostMultiplied` for transparent `CAMetalLayer`s
        // (`opaque = false`), while both our pipelines (`PREMULTIPLIED_ALPHA_BLENDING`) and Apple
        // CoreAnimation expect premultiplied RGB output.
        let premultiplied =
            cfg!(target_os = "macos") || ctx.alpha_mode == CompositeAlphaMode::PreMultiplied;
        let premult_u32 = u32::from(premultiplied);

        self.active_particles = active_particles.min(res.particle_cap);
        self.elapsed_time += ctx.dt_secs;
        self.frame_counter = self.frame_counter.wrapping_add(1);
        self.interactive_hold_secs = (self.interactive_hold_secs - ctx.dt_secs).max(0.0);
        self.lively_hold_secs = (self.lively_hold_secs - ctx.dt_secs).max(0.0);
        self.slab_active_hold_secs = (self.slab_active_hold_secs - ctx.dt_secs).max(0.0);

        if self.last_hour_check.elapsed().as_secs() >= 5 {
            self.cached_hour = local_hour_of_day();
            self.last_hour_check = Instant::now();
        }

        let scale = ctx.monitor.scale_factor.max(0.25);
        let monitor_w_phys = ctx.monitor.width.max(1) as f32;
        let monitor_h_phys = ctx.monitor.height.max(1) as f32;
        let monitor_w_log = ctx.monitor.logical_width().max(1.0);
        let monitor_h_log = ctx.monitor.logical_height().max(1.0);
        let cursor_local_x = (ctx.state.cursor.x - ctx.monitor.x as f32) * scale;
        let cursor_local_y = (ctx.state.cursor.y - ctx.monitor.y as f32) * scale;
        let cur_pos = [cursor_local_x, cursor_local_y];
        let cursor_logical = Vec2::new(cursor_local_x / scale, cursor_local_y / scale);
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
        let swept_prev_logical = Vec2::new(swept_prev_pos[0] / scale, swept_prev_pos[1] / scale);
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
        let cursor_vel_logical = Vec2::new(
            self.smoothed_cursor_vel[0] / scale,
            self.smoothed_cursor_vel[1] / scale,
        );

        let wind = wind_vector(cfg.snow.wind_direction_deg, cfg.snow.wind_strength);
        let gust_dir = if wind.x < -5.0 { -1.0 } else { 1.0 };
        let monitor_seed = (ctx.monitor.id % 1009) as f32 * 0.01;
        let weather_gust = if cfg.snow.live_weather && cfg.quality.wind_gusts_enabled {
            let slow = 0.5 + 0.5 * (self.elapsed_time * 0.068 + monitor_seed * 1.9).sin();
            let fast = 0.5 + 0.5 * (self.elapsed_time * 0.172 + monitor_seed * 4.7).sin();
            (0.65 * slow + 0.35 * fast).powf(2.2)
        } else {
            0.0
        };

        // ---- one-shot global inputs -------------------------------------
        let pickup_pressed = self
            .last_pickup_seq
            .replace(ctx.state.snowball_pickup_seq)
            .is_some_and(|prev| prev != ctx.state.snowball_pickup_seq);
        let release_pressed = self
            .last_release_seq
            .replace(ctx.state.snowball_release_seq)
            .is_some_and(|prev| prev != ctx.state.snowball_release_seq);

        let click_new = ctx.state.left_click_seq != self.last_click_seq;
        self.last_click_seq = ctx.state.left_click_seq;
        let click_local_logical = Vec2::new(
            ctx.state.last_click_pos[0] - ctx.monitor.x as f32,
            ctx.state.last_click_pos[1] - ctx.monitor.y as f32,
        );
        let click_inside = click_local_logical.x >= -2.0
            && click_local_logical.y >= -2.0
            && click_local_logical.x <= monitor_w_log + 2.0
            && click_local_logical.y <= monitor_h_log + 2.0;
        let click_here = click_new && click_inside;

        if ctx.state.drop_icicles_seq != self.last_drop_icicles_seq {
            self.last_drop_icicles_seq = ctx.state.drop_icicles_seq;
            self.icicles_sim.drop_all();
            self.lively_hold_secs = self.lively_hold_secs.max(0.6);
        }
        if ctx.state.regrow_icicles_seq != self.last_regrow_icicles_seq {
            self.last_regrow_icicles_seq = ctx.state.regrow_icicles_seq;
            self.icicles_sim.regrow_all();
        }
        if ctx.state.clear_condensation_seq != self.last_clear_condensation_seq {
            self.last_clear_condensation_seq = ctx.state.clear_condensation_seq;
            self.condensation_sim.clear();
            self.lively_hold_secs = self.lively_hold_secs.max(0.25);
        }
        if ctx.state.reset_desktop_ice_seq != self.last_reset_desktop_ice_seq {
            self.last_reset_desktop_ice_seq = ctx.state.reset_desktop_ice_seq;
            self.desktop_ice_sim.reset();
            self.lively_hold_secs = self.lively_hold_secs.max(0.5);
        }

        // ---- snowball -----------------------------------------------------
        let snowballs_on = has_snow && cfg.snow.snowballs_enabled;
        self.snowball_sim.step_with_release(
            ctx.monitor,
            &ctx.state.windows,
            cursor_logical,
            cursor_vel_logical,
            ctx.dt_secs,
            pickup_pressed,
            release_pressed,
            ctx.state.cursor.left_down,
            cfg.snow.max_drift_height_px,
            cfg.snow.opacity,
            snowballs_on,
        );
        if !snowballs_on {
            self.snowball_sim.set_presence(None);
        }

        // ---- garland ------------------------------------------------------
        if self.garland_sim.is_none() {
            self.garland_sim = Some(GarlandSim::new(ctx.monitor));
        }
        if let Some(garland) = self.garland_sim.as_mut() {
            garland.step(
                ctx.monitor,
                cursor_logical,
                cursor_vel_logical,
                &cfg.garland,
                &cfg.snow,
                ctx.dt_secs,
            );
            // `take_shed_events()` has no generic CPU->GPU particle spawn API here;
            // wire-snow shedding is therefore intentionally visual-only (wire thins).
        }
        if garland_on && cursor_logical.y < 110.0 && cursor_vel_logical.length() > 40.0 {
            self.lively_hold_secs = self.lively_hold_secs.max(0.25);
        }

        // ---- drift masses & snow presence readback -----------------------
        let blow_gust = if self.gust_timer > 0.0 {
            let progress = 1.0 - (self.gust_timer / GUST_SWEEP_SECS).clamp(0.0, 1.0);
            self.gust_timer = (self.gust_timer - ctx.dt_secs).max(0.0);
            let gust_x = if gust_dir > 0.0 {
                -150.0 + progress * (monitor_w_phys + 300.0)
            } else {
                (monitor_w_phys + 150.0) - progress * (monitor_w_phys + 300.0)
            };
            Some((gust_x, gust_dir))
        } else {
            None
        };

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
        if ledge_out.any_slabs_emitted {
            self.interactive_hold_secs = self.interactive_hold_secs.max(1.20);
            self.lively_hold_secs = self.lively_hold_secs.max(2.00);
            self.slab_active_hold_secs = 4.50;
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

        // Feed the latest GPU drift summary (if any) back into the snowball sim.
        if !self.presence_pending.load(Ordering::Relaxed) {
            let readback = self
                .presence_readback
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            if let Some(words) = readback {
                let summary = snowball::LedgeSnowSummary::from_words(words);
                let gpu_windows = &ledge_out.gpu_windows;
                let entries = summary.window_presence(&ctx.state.windows, |id| {
                    let owner = window_owner_id(id);
                    gpu_windows
                        .iter()
                        .find(|g| g.owner_id == owner)
                        .map(|g| g.slot_idx)
                });
                let mut cache = SnowPresenceCache::new();
                cache.set_entries(entries);
                self.snowball_sim.set_presence(Some(cache));
            }
        }
        if self.presence_copy_queued && !self.presence_pending.load(Ordering::Relaxed) {
            // The copy was submitted with the previous frame; mapping now cannot block.
            self.presence_copy_queued = false;
            let staging = res.snow_summary_staging.clone();
            let staging_cb = staging.clone();
            let pending = Arc::clone(&self.presence_pending);
            let slot = Arc::clone(&self.presence_readback);
            pending.store(true, Ordering::Relaxed);
            staging.slice(..).map_async(MapMode::Read, move |result| {
                if result.is_ok() {
                    if let Ok(data) = staging_cb.slice(..).get_mapped_range() {
                        let mut words = [0u32; LEDGE_SUMMARY_WORDS];
                        let bytes = &data[..SNOW_SUMMARY_BYTES as usize];
                        for (i, word) in words.iter_mut().enumerate() {
                            *word = u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
                        }
                        drop(data);
                        if let Ok(mut guard) = slot.lock() {
                            *guard = Some(words);
                        }
                    }
                    staging_cb.unmap();
                }
                pending.store(false, Ordering::Relaxed);
            });
            let _ = ctx.device.poll(wgpu::PollType::Poll);
        }

        // ---- desktop ice (before icicles so ice dust spawns this frame) ---
        let cursor_in_monitor = ctx.state.cursor.x >= ctx.monitor.x as f32
            && ctx.state.cursor.y >= ctx.monitor.y as f32
            && ctx.state.cursor.x <= ctx.monitor.x as f32 + monitor_w_log
            && ctx.state.cursor.y <= ctx.monitor.y as f32 + monitor_h_log;
        let desktop_ice_active = cfg.atmosphere.desktop_ice_enabled
            && (!cfg.atmosphere.desktop_ice_only_winter || has_snow);
        let desktop_ice_cursor = cursor_in_monitor.then_some(DesktopIceCursor {
            pos: [cursor_logical.x, cursor_logical.y],
            prev: Some([swept_prev_logical.x, swept_prev_logical.y]),
            speed: cursor_vel_logical.length(),
            left_down: ctx.state.cursor.left_down,
            valid: true,
        });
        let ice_out = self.desktop_ice_sim.step_ice(
            ctx.monitor,
            &ctx.state.windows,
            ctx.dt_secs,
            desktop_ice_active,
            cfg.atmosphere.desktop_ice_intensity,
            cfg.atmosphere.desktop_ice_refreeze_rate,
            desktop_ice_cursor,
        );
        if ice_out.touched {
            self.interactive_hold_secs = self.interactive_hold_secs.max(0.35);
        }
        // Slow background wallpaper ice growth/refreeze stays smooth at Calm (30 FPS);
        // only interactive cursor scratching escalates frame pacing.
        let _ = (ice_out.active_refreeze, ice_out.active_growth);
        let mut ice_scratch_sound: Option<SoundEvent> = None;
        for ev in &ice_out.scratch_events {
            self.icicles_sim
                .spawn_ice_dust(ev.pos_logical, ev.vel_logical, ev.intensity);
            if self.elapsed_time - self.last_ice_sound_time >= 0.14 {
                self.last_ice_sound_time = self.elapsed_time;
                ice_scratch_sound = Some(SoundEvent {
                    kind: SoundEventKind::SnowBrush,
                    pitch_scale: 1.18,
                    intensity: (ev.intensity * 0.42).clamp(0.10, 0.50),
                });
            }
        }

        // ---- icicles ------------------------------------------------------
        for hit in self.snowball_sim.hits() {
            if self
                .icicles_sim
                .hit_by_projectile(hit.pos, hit.prev_pos, hit.radius, hit.vel)
            {
                self.lively_hold_secs = self.lively_hold_secs.max(0.4);
            }
        }

        let icicles_cfg = IciclesConfig {
            enabled: icicles_on,
            screen_icicles_enabled: screen_icicles_on,
            window_icicles_enabled: window_icicles_on,
            drops_enabled: cfg.atmosphere.icicle_drops_enabled && icicles_on,
            mouse_interaction: true,
            garland_enabled: garland_on,
            opacity: cfg.snow.opacity.clamp(0.0, 1.0),
            max_length_px: cfg.atmosphere.icicle_max_length_px,
            wind_x: wind.x,
            ..IciclesConfig::default()
        };
        let garland_light = self.garland_sim.as_ref();
        let light_fn = |x: f32, y: f32| -> LightSample {
            match garland_light {
                Some(g) => {
                    let l = g.sample_light(x, y, 240.0);
                    LightSample {
                        color: l.color,
                        intensity: l.intensity,
                    }
                }
                None => LightSample::default(),
            }
        };
        let ic_out = self.icicles_sim.step_with_light(
            ctx.monitor,
            &ctx.state.windows,
            cursor_logical,
            cursor_vel_logical,
            click_here,
            ctx.dt_secs,
            &icicles_cfg,
            Some(&light_fn),
        );
        if self
            .icicles_sim
            .top_icicles()
            .iter()
            .any(|i| i.state == IcicleState::Falling)
            || !self.icicles_sim.debris_instances().is_empty()
        {
            self.interactive_hold_secs = self.interactive_hold_secs.max(0.4);
        }

        // ---- click effects ------------------------------------------------
        let mut click_sound = None;
        let mut click_deposits = Vec::new();
        if click_on && click_here {
            let outcome = self.click_effects_sim.trigger(
                ctx.monitor,
                click_local_logical,
                cfg.click_effects.style,
                cfg.click_effects.scale,
                true,
            );
            click_sound = outcome.sound;
            self.lively_hold_secs = self.lively_hold_secs.max(0.5);
        }
        if click_on {
            let mut surfaces: Vec<ClickDriftSurface> =
                Vec::with_capacity(ledge_out.gpu_windows.len() + 1);
            for w in &ledge_out.gpu_windows {
                if w.flags & 1 != 0 {
                    // skip panels; they are not usable drift shelves
                    continue;
                }
                surfaces.push(ClickDriftSurface {
                    x0: w.min_x / scale,
                    x1: w.max_x / scale,
                    y: w.min_y / scale,
                });
            }
            surfaces.push(ClickDriftSurface {
                x0: 0.0,
                x1: monitor_w_log,
                y: monitor_h_log,
            });
            let garland_sample = self
                .garland_sim
                .as_ref()
                .map(|g| g.sample_light(monitor_w_log * 0.5, 30.0, 300.0))
                .unwrap_or_default();
            click_deposits = self.click_effects_sim.step(
                ctx.monitor,
                ctx.dt_secs,
                self.elapsed_time,
                wind,
                weather_gust,
                &surfaces,
                garland_sample.color,
                garland_sample.intensity,
            );
            if self.click_effects_sim.is_active() {
                self.lively_hold_secs = self.lively_hold_secs.max(0.25);
            }
        } else {
            self.click_effects_sim.clear();
        }

        // ---- corner frost ------------------------------------------------
        let frost_cursor = CornerFrostCursor {
            pos: [cursor_logical.x, cursor_logical.y],
            prev: Some([swept_prev_logical.x, swept_prev_logical.y]),
            speed: cursor_vel_logical.length(),
            valid: cursor_in_monitor,
        };
        self.corner_frost_sim.step(
            ctx.monitor,
            ctx.dt_secs,
            CornerFrostParams {
                frost_enabled: frost_on,
                deep: cfg.atmosphere.deep_corner_frost,
                cursor_melt: cfg.atmosphere.corner_frost_cursor_melt,
                frost_density: cfg.atmosphere.frost_density,
                weather_gust,
            },
            Some(frost_cursor),
        );
        if frost_on && self.corner_frost_sim.has_melt() {
            self.interactive_hold_secs = self.interactive_hold_secs.max(0.35);
        }
        if frost_on && self.corner_frost_sim.take_atlas_dirty() {
            let (atlas_w, atlas_h) = self.corner_frost_sim.atlas_size();
            ctx.queue.write_texture(
                TexelCopyTextureInfo {
                    texture: &res._corner_frost_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                self.corner_frost_sim.atlas_bytes(),
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(atlas_w * 2),
                    rows_per_image: Some(atlas_h),
                },
                Extent3d {
                    width: atlas_w,
                    height: atlas_h,
                    depth_or_array_layers: 1,
                },
            );
        }

        // ---- desktop ice texture upload -----------------------------------
        if self.desktop_ice_sim.take_dirty() {
            let (ice_w, ice_h) = self.desktop_ice_sim.grid_size();
            let (ice_w, ice_h) = (ice_w.min(res.desktop_ice_w), ice_h.min(res.desktop_ice_h));
            if ice_w > 0 && ice_h > 0 {
                ctx.queue.write_texture(
                    TexelCopyTextureInfo {
                        texture: &res.desktop_ice_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    self.desktop_ice_sim.bytes(),
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(ice_w * 2),
                        rows_per_image: Some(ice_h),
                    },
                    Extent3d {
                        width: ice_w,
                        height: ice_h,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        // ---- condensation -------------------------------------------------
        let cond_cursor = cursor_in_monitor.then_some(CondensationCursor {
            pos_logical: cursor_logical,
            vel_logical: cursor_vel_logical,
            left_down: ctx.state.cursor.left_down,
        });
        let cond_out = self.condensation_sim.step(
            ctx.dt_secs,
            &cfg.condensation,
            has_rain,
            cond_cursor,
            &ctx.state.windows,
            ctx.monitor,
        );
        if cond_out.wiped {
            self.interactive_hold_secs = self.interactive_hold_secs.max(0.35);
        }
        if cond_out.active_buildup {
            self.lively_hold_secs = self.lively_hold_secs.max(0.25);
        }
        let cond_drips = if cfg.condensation.enabled && cfg.condensation.drips_enabled {
            self.condensation_sim.take_spawned_drops()
        } else {
            let _ = self.condensation_sim.take_spawned_drops();
            Vec::new()
        };

        // ---- upload per-effect uniforms/instances -------------------------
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

        let garland_bulbs = self
            .garland_sim
            .as_ref()
            .map(|g| g.bulb_instances())
            .unwrap_or(&[]);
        self.garland_bulb_count = garland_bulbs.len().min(MAX_GARLAND_BULBS) as u32;
        if self.garland_bulb_count > 0 {
            ctx.queue.write_buffer(
                &res.garland_bulb_buf,
                0,
                bytemuck::cast_slice(&garland_bulbs[..self.garland_bulb_count as usize]),
            );
        }
        let garland_wire = self
            .garland_sim
            .as_ref()
            .map(|g| g.wire_vertices())
            .unwrap_or(&[]);
        let wire_verts = garland_wire.len().min(MAX_GARLAND_WIRE) as u32;
        self.garland_wire_count = wire_verts.saturating_sub(1);
        if wire_verts > 0 {
            ctx.queue.write_buffer(
                &res.garland_wire_buf,
                0,
                bytemuck::cast_slice(&garland_wire[..wire_verts as usize]),
            );
        }
        if let Some(garland) = self.garland_sim.as_ref() {
            ctx.queue.write_buffer(
                &res.garland_uniform_buf,
                0,
                bytemuck::bytes_of(&garland.uniforms(premultiplied)),
            );
        }

        let icicle_instances = self.icicles_sim.icicle_instances();
        self.icicle_count = icicle_instances.len().min(MAX_ICICLE_INSTANCES) as u32;
        if self.icicle_count > 0 {
            ctx.queue.write_buffer(
                &res.icicle_instance_buf,
                0,
                bytemuck::cast_slice(&icicle_instances[..self.icicle_count as usize]),
            );
        }
        let drop_instances = self.icicles_sim.drop_instances();
        self.drop_count = drop_instances.len().min(MAX_DROP_INSTANCES) as u32;
        if self.drop_count > 0 {
            ctx.queue.write_buffer(
                &res.drop_instance_buf,
                0,
                bytemuck::cast_slice(&drop_instances[..self.drop_count as usize]),
            );
        }
        let debris_instances = self.icicles_sim.debris_instances();
        self.debris_count = debris_instances.len().min(MAX_DEBRIS_INSTANCES) as u32;
        if self.debris_count > 0 {
            ctx.queue.write_buffer(
                &res.debris_instance_buf,
                0,
                bytemuck::cast_slice(&debris_instances[..self.debris_count as usize]),
            );
        }
        ctx.queue.write_buffer(
            &res.icicles_uniform_buf,
            0,
            bytemuck::bytes_of(&self.icicles_sim.uniforms_with_tod(
                ctx.monitor,
                premultiplied,
                tod_tint,
                self.cached_hour,
            )),
        );

        let bulbs_on = self.garland_bulb_count > 0;
        let garland_flag = u32::from(garland_on && bulbs_on);

        let desktop_ice_uniforms = DesktopIceUniforms {
            screen_size: [monitor_w_phys, monitor_h_phys],
            dpi: scale,
            time: self.elapsed_time,
            intensity: cfg.atmosphere.desktop_ice_intensity.clamp(0.0, 1.0),
            growth: self.desktop_ice_sim.growth(),
            style: desktop_ice_style_id(cfg.atmosphere.desktop_ice_style),
            refraction_strength: cfg.liquid_glass.refraction_strength,
            blur_strength: cfg.liquid_glass.blur_strength,
            has_backdrop: u32::from(has_backdrop),
            premultiplied: premult_u32,
            time_of_day_tint: tod_tint,
            time_of_day_hour: self.cached_hour,
            monitor_seed,
            window_count: if self.ice_below_windows {
                0
            } else {
                ledge_out.gpu_windows.len() as u32
            },
            garland_enabled: garland_flag,
            bulb_count: self.garland_bulb_count,
            _pad: [0; 3],
        };
        ctx.queue.write_buffer(
            &res.desktop_ice_uniform_buf,
            0,
            bytemuck::bytes_of(&desktop_ice_uniforms),
        );
        self.desktop_ice_visible =
            desktop_ice_uniforms.growth > 0.002 && desktop_ice_uniforms.intensity > 0.002;
        if self.desktop_ice_visible {
            let key = DesktopIceMaterial::key(ctx.monitor);
            if self
                .desktop_ice_material
                .as_ref()
                .is_none_or(|material| material.key != key)
            {
                self.desktop_ice_material = Some(DesktopIceMaterial::bake(
                    ctx.device,
                    ctx.encoder,
                    key,
                    &self.desktop_ice_bake_pipeline,
                    &res.desktop_ice_bg,
                    &self.desktop_ice_material_bgl,
                ));
            }
        } else if !desktop_ice_active {
            self.desktop_ice_material = None;
        }

        if cfg.condensation.enabled {
            let cond_uniforms = CondensationUniforms {
                screen_size: [monitor_w_phys, monitor_h_phys],
                dpi: scale,
                time: self.elapsed_time,
                density: cfg.condensation.density.clamp(0.0, 1.0),
                blur_strength: cfg.liquid_glass.blur_strength,
                zone_mode: zone_mode_u32(cfg.condensation.zone),
                has_backdrop: u32::from(has_backdrop),
                premultiplied: premult_u32,
                time_of_day_tint: tod_tint,
                time_of_day_hour: self.cached_hour,
                monitor_seed,
                window_count: ledge_out.gpu_windows.len() as u32,
                garland_enabled: garland_flag,
                bulb_count: self.garland_bulb_count,
                backdrop_is_live: u32::from(backdrop_is_live),
            };
            ctx.queue.write_buffer(
                &res.condensation_uniform_buf,
                0,
                bytemuck::bytes_of(&cond_uniforms),
            );
        }

        let mut corner_uniforms = GpuCornerFrostUniforms {
            screen_size: [monitor_w_phys, monitor_h_phys],
            dpi: scale,
            time: self.elapsed_time,
            frost_height_px: 14.5 * scale,
            opacity: cfg.atmosphere.frost_density.clamp(0.0, 1.0),
            monitor_seed,
            premultiplied: premult_u32,
            ..GpuCornerFrostUniforms::default()
        };
        corner_uniforms.apply_sim(&self.corner_frost_sim);
        ctx.queue.write_buffer(
            &res.corner_frost_uniform_buf,
            0,
            bytemuck::bytes_of(&corner_uniforms),
        );

        let click_particles = self.click_effects_sim.particles();
        self.click_count = click_particles.len().min(MAX_CLICK_INSTANCES) as u32;
        if self.click_count > 0 {
            ctx.queue.write_buffer(
                &res.click_particle_buf,
                0,
                bytemuck::cast_slice(&click_particles[..self.click_count as usize]),
            );
        }
        ctx.queue.write_buffer(
            &res.click_uniform_buf,
            0,
            bytemuck::bytes_of(&click_effects::ClickUniforms {
                screen_size: [monitor_w_phys, monitor_h_phys],
                time: self.elapsed_time,
                opacity: cfg.snow.opacity.clamp(0.0, 1.0),
                premultiplied: premult_u32,
                _pad: [0; 3],
            }),
        );

        // ---- snowball GPU impulses (+ falling icicle impact craters) -----
        let mut snow_impulses = self.snowball_sim.take_impulses();
        for impact in &ic_out.impacts {
            snow_impulses.push(snowball::SnowballImpulse {
                window_id: impact.window_id,
                world_x_phys: impact.x * scale,
                radius_px: (impact.crater_width * 0.5 * scale).max(2.0),
                delta_mass: -(impact.crater_width * 0.35 * scale),
            });
        }
        for deposit in click_deposits {
            if let Some(impulse) =
                click_deposit_impulse(ctx.monitor, &ctx.state.windows, deposit, scale)
            {
                snow_impulses.push(impulse);
            }
        }
        let gpu_impulses = snowball::encode_gpu_impulses(&snow_impulses, |id| {
            let owner = window_owner_id(id);
            ledge_out
                .gpu_windows
                .iter()
                .find(|g| g.owner_id == owner)
                .map(|g| g.slot_idx)
        });
        if !gpu_impulses.is_empty() {
            ctx.queue.write_buffer(
                &res.snowball_impulse_buf,
                0,
                bytemuck::cast_slice(&gpu_impulses),
            );
        }
        ctx.queue.write_buffer(
            &res.snowball_header_buf,
            0,
            bytemuck::bytes_of(&SnowballImpulseHeader {
                count: gpu_impulses.len() as u32,
                _pad: [0; 3],
            }),
        );

        // ---- audio -------------------------------------------------------
        let mut sounds: Vec<SoundEvent> = Vec::new();
        sounds.extend(ic_out.sounds.iter().cloned());
        if let Some(sound) = ice_scratch_sound {
            sounds.push(sound);
        }
        if let Some(sound) = click_sound {
            sounds.push(sound);
        }
        sounds.extend(self.snowball_sim.take_sound_events());
        if let Some(tx) = &ctx.state.sound_tx {
            for sound in sounds {
                let _ = tx.send(sound);
            }
        }

        let click_puff = self.click_effects_sim.puff();
        let uniforms = SimUniforms {
            screen_size: [monitor_w_phys, monitor_h_phys],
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
            premultiplied: premult_u32,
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
            rain_mist_intensity: if has_rain {
                cfg.rain.mist_intensity
            } else {
                0.0
            },
            snow_style: cfg.snow.snow_style as u32,
            snow_shape: cfg.snow.snow_shape as u32,
            garland_enabled: u32::from(garland_on && bulbs_on),
            bulb_count: self.garland_bulb_count,
            click_puff_pos: click_puff
                .map(|p| [p.pos.x * scale, p.pos.y * scale])
                .unwrap_or([0.0; 2]),
            click_puff_strength: click_puff.map(|p| p.strength).unwrap_or(0.0),
            weather_gust,
            corner_frost_growth: self.corner_frost_sim.growth(),
            corner_frost_wide: u32::from(self.corner_frost_sim.wide()),
            has_melt_map: u32::from(self.corner_frost_sim.has_melt()),
            monitor_seed,
            frost_height_px: 14.5 * scale,
            left_down: u32::from(ctx.state.cursor.left_down),
            _pad: [0; 2],
        };
        ctx.queue
            .write_buffer(&res.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        self.snowball_count = self.snowball_sim.sprites().len() as u32;
        if self.snowball_count > 0 {
            let su = SnowballUniforms {
                screen_size: [res.screen_w as f32, res.screen_h as f32],
                sprite_count: self.snowball_count,
                premultiplied: premult_u32,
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
        let impulse_count = gpu_impulses.len() as u32;

        {
            let mut cpass = ctx
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("snow-compute-pass"),
                    timestamp_writes: None,
                });

            if mask_dirty {
                cpass.set_pipeline(&self.mask_pipeline);
                cpass.set_bind_group(0, &res.mask_bg, &[]);
                cpass.dispatch_workgroups(gx_groups, gy_groups, 1);
            }

            if has_snow {
                // 1. Step airborne snow slabs BEFORE `ledge_sim` only while slabs can be alive
                //    (zero GPU cost when idle). Landed slabs deposit into `ledge_deposit` and
                //    `ledge_sim` merges them on the exact same frame.
                if self.slab_active_hold_secs > 0.0 {
                    cpass.set_pipeline(&self.slab_sim_pipeline);
                    cpass.set_bind_group(0, &res.slab_sim_bg, &[]);
                    cpass.dispatch_workgroups((MAX_SNOW_SLABS as u32).div_ceil(64), 1, 1);
                }

                // 2. Update 1D window/floor snow ledges (consumes `ledge_deposit`, handles
                //    cursor brushing -> `spawn_ring`, and detaches cohesive `SnowSlab`s).
                cpass.set_pipeline(&self.ledge_sim_pipeline);
                cpass.set_bind_group(0, &res.ledge_sim_bg[read_idx], &[]);
                cpass.dispatch_workgroups(
                    (MAX_LEDGE_COLS as u32).div_ceil(64),
                    MAX_LEDGE_SLOTS as u32,
                    1,
                );

                // 3. Step dedicated burst pool (`0..2048`) + ambient flakes (`2048..`) AFTER
                //    `ledge_sim` (reading freshly written `ledge_out` via `read_idx ^ 1`) so
                //    cursor-brushed snow appears on the EXACT SAME FRAME with 0-frame latency!
                let total_particles = BURST_PARTICLE_SLOTS + self.active_particles;
                cpass.set_pipeline(&self.particles_pipeline);
                cpass.set_bind_group(0, &res.particles_bg[read_idx ^ 1], &[]);
                cpass.dispatch_workgroups(total_particles.div_ceil(64), 1, 1);

                if impulse_count > 0 {
                    cpass.set_pipeline(&self.snowball_impulse_pipeline);
                    cpass.set_bind_group(0, &res.ledge_edit_bg[read_idx], &[]);
                    cpass.set_bind_group(1, &res.snowball_impulse_bg, &[]);
                    cpass.dispatch_workgroups(
                        (MAX_LEDGE_COLS as u32).div_ceil(64),
                        MAX_LEDGE_SLOTS as u32,
                        1,
                    );
                }

                // Presence summary: 64 lanes per slot OR the occupied column bits.
                cpass.set_pipeline(&self.snow_summary_pipeline);
                cpass.set_bind_group(0, &res.ledge_edit_bg[read_idx], &[]);
                cpass.set_bind_group(1, &res.snowball_impulse_bg, &[]);
                cpass.dispatch_workgroups(1, MAX_LEDGE_SLOTS as u32, 1);
            }
        }

        if has_snow
            && self
                .frame_counter
                .is_multiple_of(SNOW_PRESENCE_READBACK_FRAMES)
            && !self.presence_copy_queued
            && !self.presence_pending.load(Ordering::Relaxed)
        {
            ctx.encoder.copy_buffer_to_buffer(
                &res.snow_summary_buf,
                0,
                &res.snow_summary_staging,
                0,
                SNOW_SUMMARY_BYTES,
            );
            self.presence_copy_queued = true;
        }

        // Step Rain / Glass Droplets simulation + offscreen Liquid Glass scalar-field pass
        let glass_only_for_condensation =
            !has_rain && cfg.condensation.enabled && cfg.condensation.drips_enabled;
        if has_rain || glass_only_for_condensation {
            let rain_wind = wind_vector(cfg.rain.wind_direction_deg, cfg.rain.wind_strength);
            let mut effective_rain_cfg = cfg.rain.clone();
            if glass_only_for_condensation {
                effective_rain_cfg.intensity = 0.0;
                effective_rain_cfg.glass_density = 0.0;
                effective_rain_cfg.glass_drops_enabled = true;
                effective_rain_cfg.splashes_enabled = false;
                if effective_rain_cfg.drop_surface == de_core::types::RainDropSurface::Windows {
                    effective_rain_cfg.drop_surface = de_core::types::RainDropSurface::Both;
                }
            }
            let mut external_drops: Vec<ExternalGlassDrop> =
                Vec::with_capacity(cond_drips.len() + ic_out.drop_hits.len());
            for drip in cond_drips {
                external_drops.push(ExternalGlassDrop {
                    pos_logical: drip.pos_logical,
                    radius: drip.radius,
                    window_id: drip.window_id,
                });
            }
            for hit in &ic_out.drop_hits {
                external_drops.push(ExternalGlassDrop {
                    pos_logical: Vec2::new(hit.x, hit.y),
                    radius: hit.radius,
                    window_id: hit.window_id,
                });
            }

            let rain_out = self.rain_sim.step_rain(
                ctx.monitor,
                &ctx.state.windows,
                cursor_logical,
                cursor_vel_logical,
                rain_wind,
                ctx.dt_secs,
                &effective_rain_cfg,
                cfg.snow.rounded_corners,
                cfg.snow.corner_radius_px,
                cfg.snow.window_shake_sensitivity,
                blow_gust.map(|(gx, gd)| (gx / scale, gd)),
                weather_gust,
                self.elapsed_time,
                &external_drops,
            );

            if cfg.condensation.enabled && !rain_out.wipe_trails.is_empty() {
                let trails: Vec<CondensationWipeTrail> = rain_out
                    .wipe_trails
                    .iter()
                    .map(|seg| CondensationWipeTrail {
                        prev_pos_logical: seg.prev_pos_logical,
                        cur_pos_logical: seg.cur_pos_logical,
                        radius_logical: seg.radius_logical,
                        window_id: seg.window_id,
                    })
                    .collect();
                self.condensation_sim.carve_drop_trails(&trails);
            }

            if rain_out.any_interactive || rain_out.has_active_falling_drops {
                self.interactive_hold_secs = self.interactive_hold_secs.max(0.35);
            }
            if rain_out.any_lively {
                self.lively_hold_secs = self.lively_hold_secs.max(0.25);
            }

            self.rain_streak_count = rain_out.streaks.len().min(MAX_RAIN_STREAKS) as u32;
            if self.rain_streak_count > 0 {
                let ru = GpuRainUniforms {
                    screen_size: [res.screen_w as f32, res.screen_h as f32],
                    premultiplied: premult_u32,
                    time_of_day_tint: tod_tint,
                    time_of_day_hour: self.cached_hour,
                    scale_factor: scale,
                    _pad: [0.0; 2],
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
                let gu = GpuGlassUniforms {
                    screen_size: [res.screen_w as f32, res.screen_h as f32],
                    texel_size: [1.0 / res.rain_field_w as f32, 1.0 / res.rain_field_h as f32],
                    premultiplied: premult_u32,
                    opacity: cfg.rain.opacity.clamp(0.0, 1.0),
                    refraction_strength: cfg.liquid_glass.refraction_strength,
                    dispersion: cfg.liquid_glass.dispersion,
                    caustic_intensity: cfg.liquid_glass.caustic_intensity,
                    has_backdrop: u32::from(has_backdrop),
                    backdrop_is_live: u32::from(backdrop_is_live),
                    time_of_day_tint: tod_tint,
                    time_of_day_hour: self.cached_hour,
                    garland_enabled: garland_flag,
                    bulb_count: self.garland_bulb_count,
                    grid_size_x: res.grid_w,
                    grid_size_y: res.grid_h,
                    cell_px: res.cell_px as f32,
                    _pad0: [0; 2],
                    wallpaper_tint: shadow_tint,
                    _pad1: 0.0,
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

        // Upload condensation Rg8Unorm texture ONLY when dirty (after both step & drop trail carving).
        if cfg.condensation.enabled && self.condensation_sim.take_dirty() {
            let (cond_w, cond_h) = self.condensation_sim.grid_size();
            let (cond_w, cond_h) = (
                cond_w.min(res.condensation_w),
                cond_h.min(res.condensation_h),
            );
            if cond_w > 0 && cond_h > 0 {
                ctx.queue.write_texture(
                    TexelCopyTextureInfo {
                        texture: &res.condensation_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    self.condensation_sim.bytes(),
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(cond_w * 2),
                        rows_per_image: Some(cond_h),
                    },
                    Extent3d {
                        width: cond_w,
                        height: cond_h,
                        depth_or_array_layers: 1,
                    },
                );
            }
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
        let screen_icicles_on = cfg.atmosphere.icicles_enabled && cfg.quality.icicles_enabled;
        let window_icicles_on =
            cfg.atmosphere.window_icicles_enabled && cfg.quality.icicles_enabled;
        let icicles_on = screen_icicles_on || window_icicles_on;
        let frost_on = cfg.atmosphere.frost_enabled && cfg.quality.frost_enabled;
        let garland_on = cfg.garland.enabled;
        let click_on = cfg.click_effects.enabled;
        let condensation_on = cfg.condensation.enabled && self.condensation_sim.is_ready();
        let bg = &res.composite_bg[self.ping_pong];

        // 1. Desktop ice (wallpaper only, AA window cutout + Frosted Backdrop)
        if !self.ice_below_windows {
            self.draw_desktop_ice(pass);
        }

        // 2. Atmosphere (blizzard fog / rain mist)
        let draw_snow_fog = has_snow
            && cfg.quality.fog_blizzard_level > 0
            && cfg.atmosphere.fog_blizzard_intensity > 0.005;
        let draw_rain_mist = has_rain && cfg.rain.mist_intensity > 0.005;
        if draw_snow_fog || draw_rain_mist {
            pass.set_pipeline(&self.atmosphere_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        }

        // 3. Snowdrifts on windows & floor + detached cohesive falling snow slabs
        if has_snow {
            pass.set_pipeline(&self.drifts_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);

            if self.slab_active_hold_secs > 0.0 {
                pass.set_pipeline(&self.slab_render_pipeline);
                pass.set_bind_group(0, &res.slab_render_bg, &[]);
                pass.draw(0..6, 0..MAX_SNOW_SLABS as u32);
            }
        }

        // 4. Interactive glass condensation + Frosted Backdrop
        if condensation_on {
            pass.set_pipeline(&self.condensation_pipeline);
            pass.set_bind_group(0, &res.condensation_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        // 5. Liquid Glass droplets, film & caustics over windows & condensation
        if self.glass_blob_count > 0 {
            pass.set_pipeline(&self.rain_glass_pipeline);
            pass.set_bind_group(0, &res.rain_glass_bg, &[]);
            pass.draw(0..3, 0..1);
        }

        // 6. Debris (ice shards, water splashes, desktop ice dust)
        if self.debris_count > 0 {
            pass.set_pipeline(&self.debris_pipeline);
            pass.set_bind_group(0, &res.icicles_new_bg, &[]);
            pass.draw(0..6, 0..self.debris_count);
        }

        // 7. Top frost + corner frost
        if frost_on && self.corner_frost_sim.growth() > 0.002 {
            pass.set_pipeline(&self.top_frost_pipeline);
            pass.set_bind_group(0, &res.corner_frost_bg, &[]);
            pass.draw(0..6, 0..1);

            pass.set_pipeline(&self.corner_frost_pipeline);
            pass.set_bind_group(0, &res.corner_frost_bg, &[]);
            pass.draw(0..24, 0..1);
        }

        // 8. Icicles + melting drops
        if icicles_on {
            if self.icicle_count > 0 {
                pass.set_pipeline(&self.icicle_pipeline);
                pass.set_bind_group(0, &res.icicles_new_bg, &[]);
                pass.draw(0..6, 0..self.icicle_count);
            }
            if self.drop_count > 0 {
                pass.set_pipeline(&self.drop_pipeline);
                pass.set_bind_group(0, &res.icicles_new_bg, &[]);
                pass.draw(0..6, 0..self.drop_count);
            }
        }

        // 9. Falling snowflakes + dedicated burst pool + snowballs
        if has_snow {
            let total_particles = BURST_PARTICLE_SLOTS + self.active_particles;
            pass.set_pipeline(&self.flakes_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..6, 0..total_particles);
        }

        if has_snow && self.snowball_count > 0 {
            pass.set_pipeline(&self.snowball_pipeline);
            pass.set_bind_group(0, &res.snowball_bg, &[]);
            pass.draw(0..6, 0..self.snowball_count);
        }

        // 10. Rain streaks, elongated splashes, impact crowns & heavy FallingDrops
        if self.rain_streak_count > 0 {
            pass.set_pipeline(&self.rain_streaks_pipeline);
            pass.set_bind_group(0, &res.rain_streaks_bg, &[]);
            pass.draw(0..6, 0..self.rain_streak_count);
        }

        // 11. Garland + click particles
        if garland_on && self.garland_bulb_count > 0 {
            pass.set_pipeline(&self.garland_bulb_glow_pipeline);
            pass.set_bind_group(0, &res.garland_bg, &[]);
            pass.draw(0..6, 0..self.garland_bulb_count);

            if self.garland_wire_count > 0 {
                pass.set_pipeline(&self.garland_wire_pipeline);
                pass.set_bind_group(0, &res.garland_bg, &[]);
                pass.draw(0..6, 0..self.garland_wire_count);
            }

            pass.set_pipeline(&self.garland_bulb_body_pipeline);
            pass.set_bind_group(0, &res.garland_bg, &[]);
            pass.draw(0..6, 0..self.garland_bulb_count);
        }

        if click_on && self.click_count > 0 {
            pass.set_pipeline(&self.click_particles_pipeline);
            pass.set_bind_group(0, &res.click_bg, &[]);
            pass.draw(0..6, 0..self.click_count);
        }
    }
}

fn uniform_entry(
    binding: u32,
    visibility: ShaderStages,
    size_bytes: usize,
) -> BindGroupLayoutEntry {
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

fn texture_2d_entry(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Sampler(SamplerBindingType::Filtering),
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

fn create_compute_pipeline2(
    device: &Device,
    label: &str,
    bgl0: &BindGroupLayout,
    bgl1: &BindGroupLayout,
    module: &wgpu::ShaderModule,
    entry_point: &str,
) -> ComputePipeline {
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(bgl0), Some(bgl1)],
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
    create_render_pipeline_with_targets(
        device,
        label,
        &[Some(bgl)],
        module,
        vs_entry,
        fs_entry,
        &[Some(ColorTargetState {
            format: surface_format,
            blend: Some(blend),
            write_mask: ColorWrites::ALL,
        })],
    )
}

fn create_render_pipeline_with_targets(
    device: &Device,
    label: &str,
    layouts: &[Option<&BindGroupLayout>],
    module: &wgpu::ShaderModule,
    vs_entry: &str,
    fs_entry: &str,
    targets: &[Option<ColorTargetState>],
) -> RenderPipeline {
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: layouts,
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
            targets,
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
    slab_pool_buf: &Buffer,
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
            BindGroupEntry {
                binding: 7,
                resource: slab_pool_buf.as_entire_binding(),
            },
        ],
    })
}

fn make_ledge_edit_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    ledge_meta_buf: &Buffer,
    ledge_out: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("snow-ledge-edit-bg"),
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
                binding: 3,
                resource: ledge_out.as_entire_binding(),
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
fn make_composite_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    particle_buf: &Buffer,
    mask_buf: &Buffer,
    ledge_meta_buf: &Buffer,
    ledge_buf: &Buffer,
    bulb_buf: &Buffer,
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
            BindGroupEntry {
                binding: 5,
                resource: bulb_buf.as_entire_binding(),
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn make_desktop_ice_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    window_buf: &Buffer,
    scratch_view: &TextureView,
    linear_sampler: &Sampler,
    backdrop_sharp_view: &TextureView,
    backdrop_blur_view: &TextureView,
    bulb_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("desktop-ice-bg"),
        layout: bgl,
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
                resource: BindingResource::TextureView(scratch_view),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Sampler(linear_sampler),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(backdrop_sharp_view),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::TextureView(backdrop_blur_view),
            },
            BindGroupEntry {
                binding: 6,
                resource: bulb_buf.as_entire_binding(),
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn make_condensation_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    fog_view: &TextureView,
    linear_sampler: &Sampler,
    backdrop_sharp_view: &TextureView,
    backdrop_blur_view: &TextureView,
    window_buf: &Buffer,
    bulb_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("condensation-bg"),
        layout: bgl,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(fog_view),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(linear_sampler),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::TextureView(backdrop_sharp_view),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(backdrop_blur_view),
            },
            BindGroupEntry {
                binding: 5,
                resource: window_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 6,
                resource: bulb_buf.as_entire_binding(),
            },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn make_rain_glass_bg(
    device: &Device,
    bgl: &BindGroupLayout,
    uniform_buf: &Buffer,
    field_view: &TextureView,
    field_sampler: &Sampler,
    backdrop_sharp_view: &TextureView,
    mask_buf: &Buffer,
    bulb_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("rain-glass-bg"),
        layout: bgl,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(field_view),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Sampler(field_sampler),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::TextureView(backdrop_sharp_view),
            },
            BindGroupEntry {
                binding: 4,
                resource: mask_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: bulb_buf.as_entire_binding(),
            },
        ],
    })
}

/// Returns the smallest mask grid cell size `>= requested_cell_px` whose total `MaskCell` storage
/// buffer fits inside `max_binding_bytes`, preventing wgpu `create_bind_group` validation panics
/// on Retina/5K/8K displays with `grid_cell_size_px = 1`.
fn effective_mask_cell_px(
    screen_w: u32,
    screen_h: u32,
    requested_cell_px: u32,
    max_binding_bytes: u64,
) -> u32 {
    let mut cell = requested_cell_px.clamp(1, 16);
    let elem_bytes = std::mem::size_of::<MaskCell>() as u64;
    if max_binding_bytes < elem_bytes {
        return cell;
    }
    while cell < 64 {
        let gw = u64::from(screen_w.div_ceil(cell).max(1));
        let gh = u64::from(screen_h.div_ceil(cell).max(1));
        if gw.saturating_mul(gh).saturating_mul(elem_bytes) <= max_binding_bytes {
            break;
        }
        cell += 1;
    }
    cell
}

#[cfg(test)]
pub(crate) static HEADLESS_WGPU_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::liquid_glass::{KAWASE_BLUR_WGSL, KawaseUniforms};

    #[test]
    fn effective_mask_cell_px_clamps_high_dpi_grids_to_binding_limit() {
        const LIMIT_128_MIB: u64 = 128 * 1024 * 1024;
        // 3600x2338 @ cell=1 needs 134,668,800 B (> 128 MiB) -> steps up to cell=2.
        assert_eq!(effective_mask_cell_px(3600, 2338, 1, LIMIT_128_MIB), 2);
        // With 512 MiB limit, cell=1 fits natively.
        assert_eq!(
            effective_mask_cell_px(3600, 2338, 1, 512 * 1024 * 1024),
            1
        );
        // 1920x1080 @ cell=1 needs ~33 MiB -> fits in 128 MiB unchanged.
        assert_eq!(effective_mask_cell_px(1920, 1080, 1, LIMIT_128_MIB), 1);
        // 8K (7680x4320) @ cell=1 needs ~506 MiB (> 128 MiB); cell=2 needs 132.7 MiB (<= 128 MiB).
        let cell_8k = effective_mask_cell_px(7680, 4320, 1, LIMIT_128_MIB);
        let bytes_8k = u64::from(7680u32.div_ceil(cell_8k))
            * u64::from(4320u32.div_ceil(cell_8k))
            * std::mem::size_of::<MaskCell>() as u64;
        assert!(bytes_8k <= LIMIT_128_MIB);
        assert_eq!(cell_8k, 2);
        // 10K (10240x5760) @ cell=2 needs 235.9 MiB (> 128 MiB) -> steps up to cell=3.
        assert_eq!(effective_mask_cell_px(10240, 5760, 1, LIMIT_128_MIB), 3);
    }

    #[test]
    fn gpu_struct_sizes_match_wgsl_layouts() {
        assert_eq!(std::mem::size_of::<SimUniforms>(), 288);
        assert_eq!(std::mem::size_of::<GpuWindowRect>(), 32);
        assert_eq!(std::mem::size_of::<GpuLedgeMeta>(), 64);
        assert_eq!(std::mem::size_of::<GpuWindowDelta>(), 32);
        assert_eq!(std::mem::size_of::<MaskCell>(), 16);
        assert_eq!(std::mem::size_of::<LedgeCell>(), 8);
        assert_eq!(std::mem::size_of::<Particle>(), 48);
        assert_eq!(std::mem::size_of::<SpawnParticle>(), 32);
        assert_eq!(std::mem::size_of::<SpawnCtrl>(), 8);
        assert_eq!(std::mem::size_of::<GpuSnowSlab>(), 64);
        assert_eq!(std::mem::size_of::<RainUniforms>(), 32);
        assert_eq!(std::mem::size_of::<GpuRainStreak>(), 32);
        assert_eq!(std::mem::size_of::<GlassUniforms>(), 96);
        assert_eq!(std::mem::size_of::<GpuGlassBlob>(), 32);
        assert_eq!(std::mem::size_of::<KawaseUniforms>(), 16);
        assert_eq!(std::mem::size_of::<DesktopIceUniforms>(), 80);
        assert_eq!(std::mem::size_of::<CondensationUniforms>(), 64);
        assert_eq!(std::mem::size_of::<SnowballUniforms>(), 16);
        assert_eq!(std::mem::size_of::<GpuSnowballSprite>(), 32);
        assert_eq!(std::mem::size_of::<SnowballImpulseHeader>(), 16);
        assert_eq!(std::mem::size_of::<GpuSnowballImpulse>(), 16);
        assert_eq!(std::mem::size_of::<GpuWireVertex>(), 32);
        assert_eq!(std::mem::size_of::<GpuBulbInstance>(), 32);
        assert_eq!(std::mem::size_of::<GarlandUniforms>(), 32);
        assert_eq!(std::mem::size_of::<GpuIcicleInstance>(), 80);
        assert_eq!(std::mem::size_of::<GpuDropInstance>(), 32);
        assert_eq!(std::mem::size_of::<GpuDebrisInstance>(), 32);
        assert_eq!(std::mem::size_of::<IciclePassUniforms>(), 48);
        assert_eq!(std::mem::size_of::<GpuCornerFrostUniforms>(), 48);
        assert_eq!(std::mem::size_of::<click_effects::GpuClickParticle>(), 64);
        assert_eq!(std::mem::size_of::<click_effects::ClickUniforms>(), 32);
        assert_eq!(
            std::mem::size_of::<snowball::LedgeSnowSummary>(),
            LEDGE_SUMMARY_WORDS * 4
        );
    }

    #[test]
    fn winter_uniform_offsets_match_every_shader() {
        macro_rules! offsets {
            ($($field:ident),+) => {
                [$( (stringify!($field), std::mem::offset_of!(SimUniforms, $field)) ),+]
            };
        }
        let expected = offsets!(
            snow_style,
            snow_shape,
            garland_enabled,
            bulb_count,
            click_puff_pos,
            click_puff_strength,
            weather_gust,
            corner_frost_growth,
            corner_frost_wide,
            has_melt_map,
            monitor_seed,
            frost_height_px
        );
        for src in [
            WINDOW_MASK_WGSL,
            LEDGE_SIM_WGSL,
            SLAB_SIM_WGSL,
            SLAB_RENDER_WGSL,
            PARTICLES_WGSL,
            COMPOSITE_WGSL,
        ] {
            let module = naga::front::wgsl::parse_str(src).unwrap();
            let (_, ty) = module
                .types
                .iter()
                .find(|(_, ty)| ty.name.as_deref() == Some("SimUniforms"))
                .unwrap();
            let naga::TypeInner::Struct { members, span } = &ty.inner else {
                panic!("expected a SimUniforms struct");
            };
            assert_eq!(*span as usize, std::mem::size_of::<SimUniforms>());
            for (name, offset) in expected {
                let member = members
                    .iter()
                    .find(|m| m.name.as_deref() == Some(name))
                    .unwrap();
                assert_eq!(member.offset as usize, offset, "SimUniforms.{name}");
            }
        }
    }

    #[test]
    fn wgsl_shaders_parse_and_validate_cleanly() {
        for (name, src) in [
            ("window_mask.wgsl", WINDOW_MASK_WGSL),
            ("ledge_sim.wgsl", LEDGE_SIM_WGSL),
            ("slab_sim.wgsl", SLAB_SIM_WGSL),
            ("slab_render.wgsl", SLAB_RENDER_WGSL),
            ("particles.wgsl", PARTICLES_WGSL),
            ("composite.wgsl", COMPOSITE_WGSL),
            ("rain_streaks.wgsl", RAIN_STREAKS_WGSL),
            ("rain_glass.wgsl", RAIN_GLASS_WGSL),
            ("snowball.wgsl", SNOWBALL_WGSL),
            ("garland.wgsl", GARLAND_WGSL),
            ("icicles_new.wgsl", ICICLES_NEW_WGSL),
            ("corner_frost.wgsl", CORNER_FROST_WGSL),
            ("click_particles.wgsl", CLICK_PARTICLES_WGSL),
            ("desktop_ice.wgsl", DESKTOP_ICE_WGSL),
            ("condensation.wgsl", CONDENSATION_WGSL),
            ("kawase_blur.wgsl", KAWASE_BLUR_WGSL),
            ("clean_backdrop.wgsl", liquid_glass::CLEAN_BACKDROP_WGSL),
        ] {
            let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| {
                panic!("WGSL parse failed for {name}:\n{}", e.emit_to_string(src))
            });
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
    fn wgsl_shaders_compile_to_msl_cleanly() {
        let msl_options = naga::back::msl::Options {
            lang_version: (2, 4),
            ..Default::default()
        };
        let pipeline_options = naga::back::msl::PipelineOptions::default();

        for (name, src) in [
            ("window_mask.wgsl", WINDOW_MASK_WGSL),
            ("ledge_sim.wgsl", LEDGE_SIM_WGSL),
            ("slab_sim.wgsl", SLAB_SIM_WGSL),
            ("slab_render.wgsl", SLAB_RENDER_WGSL),
            ("particles.wgsl", PARTICLES_WGSL),
            ("composite.wgsl", COMPOSITE_WGSL),
            ("rain_streaks.wgsl", RAIN_STREAKS_WGSL),
            ("rain_glass.wgsl", RAIN_GLASS_WGSL),
            ("snowball.wgsl", SNOWBALL_WGSL),
            ("garland.wgsl", GARLAND_WGSL),
            ("icicles_new.wgsl", ICICLES_NEW_WGSL),
            ("corner_frost.wgsl", CORNER_FROST_WGSL),
            ("click_particles.wgsl", CLICK_PARTICLES_WGSL),
            ("desktop_ice.wgsl", DESKTOP_ICE_WGSL),
            ("condensation.wgsl", CONDENSATION_WGSL),
            ("kawase_blur.wgsl", KAWASE_BLUR_WGSL),
            ("clean_backdrop.wgsl", liquid_glass::CLEAN_BACKDROP_WGSL),
        ] {
            let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| {
                panic!("WGSL parse failed for {name}:\n{}", e.emit_to_string(src))
            });
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::back::msl::supported_capabilities(),
            );
            let info = validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("WGSL MSL capability validation failed for {name}: {e:?}"));
            let (msl_source, _translation_info) =
                naga::back::msl::write_string(&module, &info, &msl_options, &pipeline_options)
                    .unwrap_or_else(|e| panic!("MSL translation failed for {name}: {e:?}"));
            assert!(
                !msl_source.is_empty(),
                "MSL output unexpectedly empty for {name}"
            );
        }
    }

    #[test]
    fn click_deposits_target_window_tops_and_floor() {
        let monitor = MonitorInfo {
            id: 1,
            name: "TEST".into(),
            x: 0,
            y: 0,
            width: 640,
            height: 360,
            scale_factor: 2.0,
            refresh_hz: 60.0,
        };
        let window = WindowRect {
            id: 7,
            x: 80,
            y: 120,
            width: 480,
            height: 180,
            z_order: 1,
            ..Default::default()
        };
        let deposit = |x, y| click_effects::ClickSnowDeposit {
            x,
            y,
            amount: 2.0,
            radius: 10.0,
        };
        let top = click_deposit_impulse(
            &monitor,
            std::slice::from_ref(&window),
            deposit(300.0, 120.0),
            2.0,
        )
        .expect("window-top deposit");
        assert_eq!(top.window_id, Some(7));
        assert!((top.delta_mass - 4.0).abs() < 1e-4);
        assert!((top.radius_px - 20.0).abs() < 1e-4);

        let floor = click_deposit_impulse(&monitor, &[window], deposit(300.0, 180.0), 2.0)
            .expect("floor deposit");
        assert_eq!(floor.window_id, None);
        assert!((floor.world_x_phys - 600.0).abs() < 1e-4);

        assert!(
            click_deposit_impulse(&monitor, &[], deposit(300.0, 200.0), 2.0).is_none(),
            "mid-air deposits must not add snow"
        );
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

        let gpu_wins = build_monitor_windows(&m2, &wins, true, 16.0);
        assert_eq!(gpu_wins.len(), 1);
        assert!((gpu_wins[0].min_x - 100.0).abs() < 1e-4);
        assert!((gpu_wins[0].min_y - 100.0).abs() < 1e-4);
        assert!((gpu_wins[0].max_x - 700.0).abs() < 1e-4);
        assert!((gpu_wins[0].corner_radius_px - 16.0).abs() < 1e-4);

        let sharp = build_monitor_windows(&m2, &wins, false, 16.0);
        assert_eq!(sharp[0].corner_radius_px, 0.0);
    }

    #[test]
    fn headless_wgpu_renders_snow_rain_and_mix_without_validation_errors() {
        let _gpu_guard = crate::HEADLESS_WGPU_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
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
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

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
        state.config.garland.enabled = true;
        state.config.click_effects.enabled = true;
        state.config.atmosphere.icicles_enabled = true;
        state.config.atmosphere.window_icicles_enabled = true;
        state.config.atmosphere.icicle_drops_enabled = true;
        state.config.atmosphere.frost_enabled = true;
        state.config.atmosphere.frost_density = 0.6;
        state.config.quality.icicles_enabled = true;
        state.config.quality.frost_enabled = true;
        state.config.quality.icicles_detail_level = 2;
        state.config.quality.frost_detail_level = 2;
        state.config.snow.snowballs_enabled = true;

        use de_core::types::{
            BackdropImage, CondensationZone, DesktopIceStyle, LiquidGlassMode, RainDropSurface,
            SceneMode,
        };
        let synth_w = 128u32;
        let synth_h = 72u32;
        let mut rgba = Vec::with_capacity((synth_w * synth_h * 4) as usize);
        for y in 0..synth_h {
            for x in 0..synth_w {
                rgba.push(((x * 2) % 256) as u8);
                rgba.push(((y * 3) % 256) as u8);
                rgba.push(160);
                rgba.push(255);
            }
        }
        let synth_backdrop = BackdropImage {
            width: synth_w,
            height: synth_h,
            rgba8: Arc::from(rgba.into_boxed_slice()),
            revision: 1,
            is_live: false,
            includes_overlay: false,
        };

        let scenarios = [
            (
                SceneMode::Snow,
                false,
                CondensationZone::Edges,
                DesktopIceStyle::Crystalline,
                LiquidGlassMode::Procedural,
                RainDropSurface::Windows,
                false,
            ),
            (
                SceneMode::Rain,
                false,
                CondensationZone::Windows,
                DesktopIceStyle::Frosted,
                LiquidGlassMode::Wallpaper,
                RainDropSurface::Screen,
                true,
            ),
            (
                SceneMode::Snow,
                true,
                CondensationZone::WallpaperOnly,
                DesktopIceStyle::Cracked,
                LiquidGlassMode::Wallpaper,
                RainDropSurface::Both,
                true,
            ),
            (
                SceneMode::Snow,
                false,
                CondensationZone::Fullscreen,
                DesktopIceStyle::Crystalline,
                LiquidGlassMode::Procedural,
                RainDropSurface::Windows,
                false,
            ),
        ];

        for (primary, mix, cond_zone, ice_style, lg_mode, drop_surface, with_backdrop) in scenarios
        {
            state.config.scene.primary = primary;
            state.config.scene.mix_enabled = mix;
            state.config.scene.secondary = primary.other();
            state.config.condensation.enabled = true;
            state.config.condensation.zone = cond_zone;
            state.config.condensation.drips_enabled = true;
            state.config.atmosphere.desktop_ice_enabled = true;
            state.config.atmosphere.desktop_ice_only_winter = false;
            state.config.atmosphere.desktop_ice_style = ice_style;
            state.config.liquid_glass.backdrop_mode = lg_mode;
            state.config.rain.drop_surface = drop_surface;
            state.wallpaper_backdrop = if with_backdrop {
                Some(synth_backdrop.clone())
            } else {
                None
            };
            state.revision += 1;

            scene.ice_below_windows = false;
            let mut baked_material = None;
            for frame in 0..16 {
                if frame == 8 {
                    scene.set_ice_below_windows();
                }
                if frame % 4 == 0 {
                    state.record_click(120.0 + frame as f32 * 4.0, 70.0);
                }
                if frame == 2 {
                    state.cursor.x = 30.0;
                    state.cursor.y = 30.0;
                    state.cursor.vx = 400.0;
                    state.cursor.left_down = true;
                }
                if frame == 3 {
                    state.cursor.x = 300.0;
                    state.cursor.y = 118.0;
                    state.cursor.left_down = false;
                    state.snowball_pickup_seq = state.snowball_pickup_seq.wrapping_add(1);
                }
                if frame == 6 {
                    state.cursor.vx = 900.0;
                    state.snowball_release_seq = state.snowball_release_seq.wrapping_add(1);
                }
                // Exercise live window drag + downward yank -> hovering cap -> slab detachment -> landing.
                let win_y = if frame < 8 {
                    120
                } else if frame < 12 {
                    120 + (frame - 7) * 20
                } else {
                    200
                };
                let win_x = if frame < 8 { 80 } else { 80 + (frame - 7) * 6 };
                state.windows = std::sync::Arc::new(vec![WindowRect {
                    id: 101,
                    x: win_x,
                    y: win_y,
                    width: 480,
                    height: 150,
                    z_order: 1,
                    app_class: "test".into(),
                    ..Default::default()
                }]);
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
                    if frame < 8 {
                        assert!(!scene.wallpaper_visible());
                        scene.render_into_pass(&mut pass, &monitor, &state);
                    } else {
                        assert!(scene.wallpaper_visible());
                        scene.render_wallpaper(&mut pass);
                    }
                }
                if let Some(material) = &scene.desktop_ice_material {
                    let cached = baked_material.get_or_insert_with(|| material.bind_group.clone());
                    assert_eq!(
                        *cached, material.bind_group,
                        "window movement rebaked the ice material"
                    );
                }
                queue.submit(Some(encoder.finish()));
            }
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let validation_err = pollster::block_on(error_scope.pop());
        assert!(
            validation_err.is_none(),
            "unexpected wgpu validation error: {validation_err:?}"
        );
    }
}
