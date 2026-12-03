//! Screen and window icicles, falling drops, and debris.
//!
//! Coordinate convention: every CPU position in this module is **monitor-local
//! logical pixels** (`x` grows right from the monitor's left edge, `y` grows
//! down from its top edge, `dpi == 1.0`). `WindowRect`/`MonitorInfo::{x, y}` are
//! global logical pixels, so window geometry is translated by subtracting
//! `monitor.x`/`monitor.y` before it is stored here. GPU instance buffers are
//! written in **physical** pixels by multiplying positions and sizes by
//! `monitor.scale_factor.max(0.25)`.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use de_core::policy::{is_own_overlay_class, topmost_window_at, visible_top_edge_segments};
use de_core::types::{MonitorInfo, SoundEvent, SoundEventKind, WindowRect};
use glam::Vec2;

const MAX_WINDOW_ICICLES: usize = 48;
const MAX_DROPS: usize = 8;
const MAX_DEBRIS: usize = 256;
const TOP_GRAVITY: f32 = 980.0;
const WINDOW_GRAVITY: f32 = 940.0;
const WATER_GRAVITY: f32 = 520.0;
const DEBRIS_GRAVITY_WATER: f32 = 680.0;
const DEBRIS_GRAVITY_SHARD: f32 = 940.0;
const WINDOW_MIN_DIST: f32 = 16.0;
const NEIGHBOR_RADIUS: f32 = 62.0;
const FAST_SWIPE_SPEED: f32 = 220.0;
const SLOW_SWIPE_SPEED: f32 = 25.0;

/// Screen-edge icicle lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IcicleState {
    Hanging,
    Falling,
    Regrowing,
}

/// Melting-drop lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPhase {
    Cooldown,
    RunningDown,
    GrowingAtTip,
    Falling,
}

/// Debris kinds understood by `icicles_new.wgsl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebrisKind {
    SnowMist = 0,
    IceShard = 1,
    Water = 2,
}

impl DebrisKind {
    fn as_f32(self) -> f32 {
        self as u32 as f32
    }
}

/// Optional light input supplied by the caller (garland or any other source).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LightSample {
    pub color: [f32; 3],
    pub intensity: f32,
}

/// Window-top icicle instance consumed by `icicles_new.wgsl`. 80 bytes.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuIcicleInstance {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub length: f32,
    pub seed: f32,
    pub shimmer_phase: f32,
    pub angle: f32,
    pub pivot_frac: f32,
    pub light_r: f32,
    pub light_g: f32,
    pub light_b: f32,
    pub light_amt: f32,
    pub light2_r: f32,
    pub light2_g: f32,
    pub light2_b: f32,
    pub light2_amt: f32,
    pub broken: f32,
    pub crack: f32,
    pub alpha: f32,
    pub water_run: f32,
}

/// Melting drop instance consumed by `icicles_new.wgsl`. 32 bytes.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuDropInstance {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub stretch: f32,
    pub alpha: f32,
    pub tint_r: f32,
    pub tint_g: f32,
    pub tint_b: f32,
}

/// Ice shard / snow mist / water splash instance. 32 bytes.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuDebrisInstance {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub rotation: f32,
    pub alpha: f32,
    pub kind: f32,
    pub seed: f32,
    pub tint: f32,
}

/// Per-pass uniforms. 32 bytes.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct IciclePassUniforms {
    pub screen_size: [f32; 2],
    pub dpi_scale: f32,
    pub time: f32,
    pub opacity: f32,
    pub garland_enabled: u32,
    pub premultiplied: u32,
    pub _pad: u32,
}

/// A shattered icicle hitting a window top edge or the monitor floor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IcicleImpact {
    /// Monitor-local logical pixels.
    pub x: f32,
    pub y: f32,
    pub window_id: Option<u64>,
    /// Width of the crater to carve from window snow, in logical pixels.
    pub crater_width: f32,
}

/// Stereo-relevant sound requests produced during a step.
#[derive(Debug, Clone, Default)]
pub struct IciclesOutput {
    pub sounds: Vec<SoundEvent>,
    pub impacts: Vec<IcicleImpact>,
}

/// Feature flags for one monitor.
#[derive(Debug, Clone)]
pub struct IciclesConfig {
    pub enabled: bool,
    pub screen_icicles_enabled: bool,
    pub window_icicles_enabled: bool,
    pub drops_enabled: bool,
    pub mouse_interaction: bool,
    pub garland_enabled: bool,
    pub opacity: f32,
    pub max_window_icicles: usize,
    /// Maximum screen/window icicle length in logical pixels.
    pub max_length_px: f32,
    /// Horizontal wind strength in logical px/s; gentle sway follows it.
    pub wind_x: f32,
    /// Window acceleration above this (logical px/s^2) can snap window icicles.
    pub shake_accel_px: f32,
    /// ...but only while the window itself moves faster than this (logical px/s).
    pub shake_speed_px: f32,
}

impl Default for IciclesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            screen_icicles_enabled: true,
            window_icicles_enabled: true,
            drops_enabled: true,
            mouse_interaction: true,
            garland_enabled: true,
            opacity: 1.0,
            max_window_icicles: MAX_WINDOW_ICICLES,
            max_length_px: 38.0,
            wind_x: 0.0,
            shake_accel_px: 2400.0,
            shake_speed_px: 140.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TopIcicle {
    pub anchor_x: f32,
    pub anchor_top_y: f32,
    pub base_width: f32,
    pub base_length: f32,
    pub base_angle: f32,
    pub seed: f32,
    pub shimmer_phase: f32,
    pub state: IcicleState,
    pub growth: f32,
    pub regrow_cooldown: f32,
    pub regrow_duration: f32,
    pub wobble_angle: f32,
    pub wobble_vel: f32,
    pub crack: f32,
    pub cascade_delay: f32,
    pub water_run: f32,
    pub fall_x: f32,
    pub fall_y: f32,
    pub fall_vx: f32,
    pub fall_vy: f32,
    pub fall_angle: f32,
    pub fall_ang_vel: f32,
    pub fall_length: f32,
    pub fall_width: f32,
    pub fall_alpha: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct WindowIcicle {
    pub window_id: u64,
    pub offset_x: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub base_width: f32,
    pub base_length: f32,
    pub base_angle: f32,
    pub seed: f32,
    pub growth: f32,
    pub wobble_angle: f32,
    pub wobble_vel: f32,
    pub crack: f32,
    pub z_order: u32,
    pub falling: bool,
    pub fall_x: f32,
    pub fall_y: f32,
    pub fall_vx: f32,
    pub fall_vy: f32,
    pub fall_angle: f32,
    pub fall_ang_vel: f32,
    pub fall_width: f32,
    pub fall_length: f32,
}

#[derive(Clone, Copy, Debug)]
struct DropSim {
    icicle: usize,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    radius: f32,
    run_progress: f32,
    run_duration: f32,
    grow_progress: f32,
    grow_duration: f32,
    cooldown: f32,
    phase: DropPhase,
    tint: [f32; 3],
}

#[derive(Clone, Copy, Debug)]
struct DebrisPiece {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    radius: f32,
    rotation: f32,
    rot_speed: f32,
    age: f32,
    max_age: f32,
    kind: DebrisKind,
    seed: f32,
    tint: f32,
    bounced: bool,
}

#[derive(Clone, Copy, Debug)]
struct WindowMotion {
    prev: Vec2,
    vel: Vec2,
    smooth_acc: Vec2,
}

#[derive(Clone, Copy, Debug)]
struct WindowHit {
    local_y: f32,
    id: u64,
    z_order: u32,
}

#[derive(Clone, Copy)]
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed.max(1) | 1)
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    fn f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / 16_777_216.0
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
}

/// Per-monitor icicle, drop, and debris simulation.
pub struct IciclesSim {
    top_icicles: Vec<TopIcicle>,
    window_icicles: Vec<WindowIcicle>,
    drops: Vec<DropSim>,
    debris: Vec<DebrisPiece>,
    icicle_instances: Vec<GpuIcicleInstance>,
    drop_instances: Vec<GpuDropInstance>,
    debris_instances: Vec<GpuDebrisInstance>,
    sounds: Vec<SoundEvent>,
    impacts: Vec<IcicleImpact>,
    window_motion: HashMap<u64, WindowMotion>,
    rng: Rng,
    time: f32,
    initialized: bool,
    width_hint: f32,
    window_spawn_timer: f32,
    max_len_hint: f32,
    screen_enabled_hint: bool,
    opacity: f32,
    garland_enabled: bool,
}

impl Default for IciclesSim {
    fn default() -> Self {
        Self::new()
    }
}

impl IciclesSim {
    pub fn new() -> Self {
        Self::with_seed(0x01C1_C1E5u32)
    }

    pub fn with_seed(seed: u32) -> Self {
        Self {
            top_icicles: Vec::new(),
            window_icicles: Vec::new(),
            drops: Vec::new(),
            debris: Vec::new(),
            icicle_instances: Vec::new(),
            drop_instances: Vec::new(),
            debris_instances: Vec::new(),
            sounds: Vec::new(),
            impacts: Vec::new(),
            window_motion: HashMap::new(),
            rng: Rng::new(seed),
            time: 0.0,
            initialized: false,
            width_hint: 1920.0,
            window_spawn_timer: 0.0,
            max_len_hint: 0.0,
            screen_enabled_hint: true,
            opacity: 1.0,
            garland_enabled: true,
        }
    }

    pub fn clear(&mut self) {
        self.top_icicles.clear();
        self.window_icicles.clear();
        self.drops.clear();
        self.debris.clear();
        self.icicle_instances.clear();
        self.drop_instances.clear();
        self.debris_instances.clear();
        self.sounds.clear();
        self.impacts.clear();
        self.window_motion.clear();
        self.initialized = false;
        self.window_spawn_timer = 0.0;
        self.max_len_hint = 0.0;
        self.screen_enabled_hint = true;
    }

    pub fn is_active(&self) -> bool {
        !self.top_icicles.is_empty()
            || !self.window_icicles.is_empty()
            || !self.drops.is_empty()
            || !self.debris.is_empty()
    }

    pub fn icicle_instances(&self) -> &[GpuIcicleInstance] {
        &self.icicle_instances
    }

    pub fn drop_instances(&self) -> &[GpuDropInstance] {
        &self.drop_instances
    }

    pub fn debris_instances(&self) -> &[GpuDebrisInstance] {
        &self.debris_instances
    }

    pub fn sounds(&self) -> &[SoundEvent] {
        &self.sounds
    }

    pub fn impacts(&self) -> &[IcicleImpact] {
        &self.impacts
    }

    pub fn top_icicles(&self) -> &[TopIcicle] {
        &self.top_icicles
    }

    pub fn window_icicles(&self) -> &[WindowIcicle] {
        &self.window_icicles
    }

    pub fn time(&self) -> f32 {
        self.time
    }

    /// Uniform data for binding 0, using physical monitor dimensions.
    pub fn uniforms(&self, monitor: &MonitorInfo, premultiplied: bool) -> IciclePassUniforms {
        IciclePassUniforms {
            screen_size: [monitor.width as f32, monitor.height as f32],
            dpi_scale: monitor.scale_factor.max(0.25),
            time: self.time,
            opacity: self.opacity.clamp(0.0, 1.0),
            garland_enabled: u32::from(self.garland_enabled),
            premultiplied: u32::from(premultiplied),
            _pad: 0,
        }
    }

    /// Returns true when `(global_x, global_y)` (global logical pixels) is
    /// covered by a window stacked above `z_order`.
    pub fn is_window_occluded(
        windows: &[WindowRect],
        global_x: f32,
        global_y: f32,
        z_order: u32,
    ) -> bool {
        windows.iter().any(|w| {
            !w.is_minimized
                && !w.is_on_other_desktop
                && !is_own_overlay_class(&w.app_class)
                && w.z_order > z_order
                && w.width > 0
                && w.height > 0
                && global_x >= w.x as f32
                && global_x < (w.x as i64 + w.width as i64) as f32
                && global_y >= w.y as f32
                && global_y < (w.y as i64 + w.height as i64) as f32
        })
    }

    /// Advances all icicle/drop/debris physics without a light provider.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        cursor: Vec2,
        cursor_vel: Vec2,
        left_clicked: bool,
        dt: f32,
        cfg: &IciclesConfig,
    ) -> IciclesOutput {
        self.step_with_light(
            monitor,
            windows,
            cursor,
            cursor_vel,
            left_clicked,
            dt,
            cfg,
            None,
        )
    }

    /// Advances all physics. `light(x, y)` may sample garland light in
    /// monitor-local logical pixels; it is called at most twice per icicle.
    #[allow(clippy::too_many_arguments)]
    pub fn step_with_light(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        cursor: Vec2,
        cursor_vel: Vec2,
        left_clicked: bool,
        dt: f32,
        cfg: &IciclesConfig,
        light: Option<&dyn Fn(f32, f32) -> LightSample>,
    ) -> IciclesOutput {
        self.sounds.clear();
        self.impacts.clear();
        self.opacity = cfg.opacity;
        self.garland_enabled = cfg.garland_enabled;

        let dt = dt.clamp(0.0, 0.1);
        if !cfg.enabled || monitor.width == 0 || monitor.height == 0 {
            self.clear();
            return IciclesOutput::default();
        }

        self.time += dt;
        let w = monitor.logical_width().max(1.0);
        let max_len = cfg.max_length_px.clamp(6.0, 200.0);
        if self.screen_enabled_hint != cfg.screen_icicles_enabled {
            self.screen_enabled_hint = cfg.screen_icicles_enabled;
            if cfg.screen_icicles_enabled {
                self.max_len_hint = max_len;
                self.rebuild_top_icicles(monitor, max_len);
                self.initialized = true;
            } else {
                self.top_icicles.clear();
                self.drops.clear();
            }
        }
        if cfg.screen_icicles_enabled
            && (!self.initialized || (self.width_hint - w).abs() > w * 0.02)
        {
            self.max_len_hint = max_len;
            self.rebuild_top_icicles(monitor, max_len);
            self.initialized = true;
        } else if cfg.screen_icicles_enabled && (self.max_len_hint - max_len).abs() > 0.5 {
            let scale = if self.max_len_hint > 0.0 {
                max_len / self.max_len_hint
            } else {
                1.0
            };
            self.max_len_hint = max_len;
            self.rebuild_top_icicles(monitor, max_len);
            for wi in &mut self.window_icicles {
                wi.base_length = (wi.base_length * scale).clamp(4.0, max_len);
                if wi.falling {
                    wi.fall_length = (wi.fall_length * scale).clamp(4.0, max_len);
                }
            }
        }
        self.width_hint = w;

        self.update_window_motion(windows, dt);
        self.update_window_spawns(monitor, windows, dt, cfg);
        if cfg.mouse_interaction {
            self.handle_cursor(monitor, windows, cursor, cursor_vel, left_clicked, dt);
        }
        if cfg.screen_icicles_enabled {
            self.update_top_icicles(monitor, windows, dt, cfg);
        }
        self.update_window_icicles(monitor, windows, dt, cfg);
        if cfg.screen_icicles_enabled {
            self.update_drops(monitor, windows, dt, cfg, light);
        } else {
            self.drops.clear();
            self.drop_instances.clear();
        }
        self.update_debris(monitor, windows, dt);
        self.emit_instances(monitor, windows, cfg, light);

        IciclesOutput {
            sounds: self.sounds.clone(),
            impacts: self.impacts.clone(),
        }
    }

    /// Drops every hanging screen icicle in a left-to-right cascade and
    /// detaches all window icicles.
    pub fn drop_all(&mut self) {
        let w = self.width_hint.max(1.0);
        for i in 0..self.top_icicles.len() {
            let jitter = self.rng.range(0.0, 0.07);
            let ic = &mut self.top_icicles[i];
            if ic.state == IcicleState::Hanging && ic.growth >= 0.30 {
                ic.cascade_delay = (ic.anchor_x / w) * 0.55 + jitter;
                ic.crack = 0.65;
            }
        }
        for i in 0..self.window_icicles.len() {
            if !self.window_icicles[i].falling {
                let vx = self.rng.range(-45.0, 45.0);
                self.detach_window_icicle(i, Vec2::new(vx, 25.0), 0.5);
            }
        }
    }

    /// Restores every screen icicle to full length and clears window icicles
    /// so they regenerate from the current window geometry.
    pub fn regrow_all(&mut self) {
        for ic in &mut self.top_icicles {
            ic.state = IcicleState::Hanging;
            ic.growth = 1.0;
            ic.regrow_cooldown = 0.0;
            ic.wobble_angle = 0.0;
            ic.wobble_vel = 0.0;
            ic.crack = 0.0;
            ic.cascade_delay = -1.0;
            ic.water_run = 0.0;
        }
        self.window_icicles.clear();
        self.window_spawn_timer = 0.0;
        for i in 0..self.drops.len() {
            let cooldown = self.rng.range(2.0, 6.0);
            let d = &mut self.drops[i];
            d.phase = DropPhase::Cooldown;
            d.cooldown = cooldown;
            d.run_progress = 0.0;
            d.grow_progress = 0.0;
        }
    }

    /// Tests a projectile segment (logical monitor-local) against hanging
    /// screen and window icicles. Returns true when at least one was snapped.
    pub fn hit_by_projectile(&mut self, pos: Vec2, prev_pos: Vec2, radius: f32, vel: Vec2) -> bool {
        let mut top_hits = Vec::new();
        for (i, ic) in self.top_icicles.iter().enumerate() {
            if ic.state != IcicleState::Hanging || ic.growth < 0.30 {
                continue;
            }
            let cur_len = ic.base_length * ic.growth;
            let cur_w = ic.base_width * (0.45 + 0.55 * ic.growth);
            let ang = ic.base_angle + ic.wobble_angle;
            let tip = Vec2::new(
                ic.anchor_x + ang.sin() * cur_len,
                ic.anchor_top_y + ang.cos() * cur_len,
            );
            let anchor = Vec2::new(ic.anchor_x, ic.anchor_top_y);
            let (dist, frac) = seg_seg_dist(prev_pos, pos, anchor, tip);
            if dist <= cur_w * 0.7 + radius {
                top_hits.push((i, frac));
            }
        }

        let mut window_hits = Vec::new();
        for (i, wi) in self.window_icicles.iter().enumerate() {
            if wi.falling || wi.growth < 0.25 {
                continue;
            }
            let cur_len = wi.base_length * wi.growth;
            let cur_w = wi.base_width * (0.48 + 0.52 * wi.growth);
            let ang = wi.base_angle + wi.wobble_angle;
            let tip = Vec2::new(
                wi.anchor_x + ang.sin() * cur_len,
                wi.anchor_y + ang.cos() * cur_len,
            );
            let anchor = Vec2::new(wi.anchor_x, wi.anchor_y);
            let (dist, frac) = seg_seg_dist(prev_pos, pos, anchor, tip);
            if dist <= cur_w * 0.7 + radius {
                window_hits.push((i, frac));
            }
        }

        let hit_any = !top_hits.is_empty() || !window_hits.is_empty();
        for (i, frac) in top_hits {
            self.snap_top_icicle(i, vel * 0.35, frac);
        }
        for (i, frac) in window_hits {
            self.detach_window_icicle(i, vel * 0.30, frac);
        }
        hit_any
    }

    fn rebuild_top_icicles(&mut self, monitor: &MonitorInfo, max_len: f32) {
        self.top_icicles.clear();
        self.icicle_instances.clear();
        self.drops.clear();
        self.window_spawn_timer = 0.0;

        let max_len = max_len.clamp(6.0, 200.0);
        let max_main_w = (max_len * 0.30).clamp(3.0, 18.0);
        let w = monitor.logical_width().max(1.0);
        let mut cluster_x = self.rng.range(14.0, 34.0);
        while cluster_x < w - 12.0 {
            let norm_x = cluster_x / w.max(1.0);
            let edge_factor = 0.78 + 0.58 * ((norm_x * 2.0 - 1.0).abs()).powf(1.9);
            let cluster_angle = self.rng.range(-0.042, 0.042);

            let roll = self.rng.f32();
            let (main_len, main_w) = if roll < 0.36 {
                (
                    (max_len * self.rng.range(0.72, 1.0) * edge_factor).min(max_len),
                    max_main_w * self.rng.range(0.70, 1.0),
                )
            } else if roll < 0.78 {
                (
                    (max_len * self.rng.range(0.50, 0.78) * edge_factor).min(max_len),
                    max_main_w * self.rng.range(0.55, 0.82),
                )
            } else {
                (
                    (max_len * self.rng.range(0.30, 0.52) * edge_factor).min(max_len),
                    max_main_w * self.rng.range(0.42, 0.68),
                )
            };

            let left_count = if self.rng.f32() < 0.65 {
                if self.rng.f32() < 0.35 { 2 } else { 1 }
            } else {
                0
            };
            let mut left_cursor = cluster_x;
            for k in 0..left_count {
                let scale = if k == 0 {
                    self.rng.range(0.42, 0.72)
                } else {
                    self.rng.range(0.26, 0.48)
                };
                let cw = (main_w * (0.58 + 0.30 * scale)).clamp(2.0, max_main_w);
                left_cursor -= cw * self.rng.range(0.52, 0.84);
                let lean = cluster_angle + self.rng.range(-0.03, 0.02);
                let len = (main_len * scale).clamp(4.0, max_len);
                self.add_top_icicle(left_cursor, cw, len, lean, w);
            }

            let main_lean = cluster_angle + self.rng.range(-0.02, 0.02);
            self.add_top_icicle(cluster_x, main_w, main_len, main_lean, w);

            let right_count = if self.rng.f32() < 0.72 {
                if self.rng.f32() < 0.38 { 2 } else { 1 }
            } else {
                0
            };
            let mut right_cursor = cluster_x;
            for k in 0..right_count {
                let scale = if k == 0 {
                    self.rng.range(0.40, 0.74)
                } else {
                    self.rng.range(0.24, 0.46)
                };
                let cw = (main_w * (0.58 + 0.30 * scale)).clamp(2.0, max_main_w);
                right_cursor += cw * self.rng.range(0.52, 0.84);
                let lean = cluster_angle + self.rng.range(-0.02, 0.03);
                let len = (main_len * scale).clamp(4.0, max_len);
                self.add_top_icicle(right_cursor, cw, len, lean, w);
            }

            let center_air = 1.0 + 0.55 * (1.0 - (norm_x * 2.0 - 1.0).abs());
            let gap = self.rng.range(16.0, 44.0) * center_air;
            if gap > 32.0 && self.rng.f32() < 0.55 {
                let tooth_x = right_cursor + gap * self.rng.range(0.35, 0.65);
                let width = (max_main_w * self.rng.range(0.45, 0.68)).clamp(2.0, max_main_w);
                let length = (max_len * self.rng.range(0.12, 0.26)).clamp(4.0, max_len);
                let lean = self.rng.range(-0.03, 0.03);
                self.add_top_icicle(tooth_x, width, length, lean, w);
            }

            cluster_x = right_cursor + gap;
        }

        self.build_drops();
    }

    fn add_top_icicle(&mut self, x: f32, width: f32, length: f32, lean: f32, screen_w: f32) {
        if x < 5.0 || x > screen_w - 5.0 {
            return;
        }
        let anchor_top_y = self.rng.range(0.0, 2.5);
        let seed = self.rng.range(0.0, 10.0);
        let shimmer_phase = self.rng.range(0.0, 1.0);
        self.top_icicles.push(TopIcicle {
            anchor_x: x,
            anchor_top_y,
            base_width: width,
            base_length: length,
            base_angle: lean,
            seed,
            shimmer_phase,
            state: IcicleState::Hanging,
            growth: 1.0,
            regrow_cooldown: 0.0,
            regrow_duration: 16.0,
            wobble_angle: 0.0,
            wobble_vel: 0.0,
            crack: 0.0,
            cascade_delay: -1.0,
            water_run: 0.0,
            fall_x: 0.0,
            fall_y: 0.0,
            fall_vx: 0.0,
            fall_vy: 0.0,
            fall_angle: 0.0,
            fall_ang_vel: 0.0,
            fall_length: length,
            fall_width: width,
            fall_alpha: 1.0,
        });
    }

    fn build_drops(&mut self) {
        self.drops.clear();
        let long: Vec<usize> = self
            .top_icicles
            .iter()
            .enumerate()
            .filter(|(_, ic)| ic.base_length >= (self.max_len_hint * 0.55).max(14.0))
            .map(|(i, _)| i)
            .collect();
        if long.is_empty() {
            return;
        }
        let count = long.len().min(MAX_DROPS);
        for d in 0..count {
            let icicle = long[d * long.len() / count];
            let cooldown = self.rng.range(0.8, 9.5);
            let run_duration = self.rng.range(0.65, 1.25);
            let grow_duration = self.rng.range(1.4, 2.6);
            self.drops.push(DropSim {
                icicle,
                x: 0.0,
                y: 0.0,
                vx: 0.0,
                vy: 0.0,
                radius: 0.0,
                run_progress: 0.0,
                run_duration,
                grow_progress: 0.0,
                grow_duration,
                cooldown,
                phase: DropPhase::Cooldown,
                tint: [0.0; 3],
            });
        }
    }

    fn update_window_motion(&mut self, windows: &[WindowRect], dt: f32) {
        if dt <= 1e-4 {
            return;
        }
        for w in windows {
            let cur = Vec2::new(w.x as f32, w.y as f32);
            if let Some(m) = self.window_motion.get_mut(&w.id) {
                let vel = (cur - m.prev) / dt;
                let acc = (vel - m.vel) / dt;
                m.smooth_acc = m.smooth_acc.lerp(acc, 0.25);
                m.vel = vel;
                m.prev = cur;
            } else {
                self.window_motion.insert(
                    w.id,
                    WindowMotion {
                        prev: cur,
                        vel: Vec2::ZERO,
                        smooth_acc: Vec2::ZERO,
                    },
                );
            }
        }
        self.window_motion
            .retain(|id, _| windows.iter().any(|w| w.id == *id));
    }

    fn update_window_spawns(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        dt: f32,
        cfg: &IciclesConfig,
    ) {
        if !cfg.window_icicles_enabled {
            self.window_icicles.clear();
            return;
        }
        self.window_spawn_timer -= dt;
        if self.window_spawn_timer > 0.0 {
            return;
        }
        self.window_spawn_timer = self.rng.range(0.4, 1.0);
        if self.window_icicles.len() >= cfg.max_window_icicles {
            return;
        }

        let local_w = monitor.logical_width().max(1.0);
        for owner in windows {
            if owner.is_minimized
                || owner.is_on_other_desktop
                || owner.is_desktop_or_panel
                || owner.is_fullscreen
                || owner.width == 0
                || owner.height == 0
                || is_own_overlay_class(&owner.app_class)
            {
                continue;
            }
            // Leave the topmost 18 px to the screen-edge icicles; windows just
            // below a top panel should still grow their own row.
            if (owner.y as f32 - monitor.y as f32) < 18.0 {
                continue;
            }
            let max_per_window = ((owner.width as f32 / 58.0) as i32).clamp(2, 10) as usize;
            let on_this = self
                .window_icicles
                .iter()
                .filter(|w| !w.falling && w.window_id == owner.id)
                .count();
            if on_this >= max_per_window {
                continue;
            }
            if self.window_icicles.len() >= cfg.max_window_icicles {
                break;
            }

            let segs = visible_top_edge_segments(windows, owner);
            if segs.is_empty() {
                continue;
            }
            let total: f32 = segs.iter().map(|(a, b)| (b - a).max(0) as f32).sum();
            if total <= 0.0 {
                continue;
            }
            let mut pick = self.rng.range(0.0, total);
            let mut chosen = segs[0];
            for &(a, b) in &segs {
                let len = (b - a).max(0) as f32;
                if pick <= len {
                    chosen = (a, b);
                    break;
                }
                pick -= len;
            }
            let (seg_a, seg_b) = chosen;
            if seg_b - seg_a < 4 {
                continue;
            }

            for _ in 0..4 {
                let gx = self.rng.range(seg_a as f32 + 2.0, seg_b as f32 - 2.0);
                if gx < monitor.x as f32 + 4.0 || gx > monitor.x as f32 + local_w - 4.0 {
                    continue;
                }
                let offset_x = gx - owner.x as f32;
                if offset_x < 0.0 || offset_x > owner.width as f32 - 2.0 {
                    continue;
                }
                let too_close = self.window_icicles.iter().any(|w| {
                    !w.falling
                        && w.window_id == owner.id
                        && (w.offset_x - offset_x).abs() < WINDOW_MIN_DIST
                });
                if too_close {
                    continue;
                }

                let max_len = cfg.max_length_px.clamp(6.0, 200.0);
                let base_width = (max_len * self.rng.range(0.11, 0.18)).clamp(3.0, 14.0);
                let base_length = (max_len * self.rng.range(0.45, 1.0)).clamp(4.0, max_len);
                let base_angle = self.rng.range(-0.04, 0.04);
                let seed = self.rng.range(0.0, 10.0);
                self.window_icicles.push(WindowIcicle {
                    window_id: owner.id,
                    offset_x,
                    anchor_x: gx - monitor.x as f32,
                    anchor_y: owner.y as f32 - monitor.y as f32 + 1.8,
                    base_width,
                    base_length,
                    base_angle,
                    seed,
                    growth: 0.08,
                    wobble_angle: 0.0,
                    wobble_vel: 0.0,
                    crack: 0.0,
                    z_order: owner.z_order,
                    falling: false,
                    fall_x: 0.0,
                    fall_y: 0.0,
                    fall_vx: 0.0,
                    fall_vy: 0.0,
                    fall_angle: 0.0,
                    fall_ang_vel: 0.0,
                    fall_width: base_width,
                    fall_length: base_length,
                });
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_cursor(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        cursor: Vec2,
        cursor_vel: Vec2,
        left_clicked: bool,
        dt: f32,
    ) {
        let speed = cursor_vel.length();
        let prev = cursor - cursor_vel * dt;
        let _ = (monitor, windows);

        let mut top_snaps = Vec::new();
        for i in 0..self.top_icicles.len() {
            let ic = self.top_icicles[i];
            if ic.state != IcicleState::Hanging || ic.growth < 0.30 {
                continue;
            }
            let cur_len = ic.base_length * ic.growth;
            let cur_w = ic.base_width * (0.45 + 0.55 * ic.growth);
            let ang = ic.base_angle + ic.wobble_angle;

            let clicked = left_clicked
                && cursor.y <= 150.0
                && cursor.y >= ic.anchor_top_y - 6.0
                && cursor.y <= ic.anchor_top_y + cur_len + 10.0
                && (cursor.x - ic.anchor_x).abs() <= (cur_w * 0.95).max(14.0);

            if clicked {
                let hit_frac = ((cursor.y - ic.anchor_top_y) / cur_len.max(1.0)).clamp(0.0, 1.0);
                let dir = if cursor.x >= ic.anchor_x { -1.0 } else { 1.0 };
                let impulse = Vec2::new(dir * self.rng.range(55.0, 130.0), 42.0);
                top_snaps.push((i, impulse, hit_frac));
                continue;
            }

            if speed >= SLOW_SWIPE_SPEED && prev.y.min(cursor.y) <= 145.0 {
                let tip = Vec2::new(
                    ic.anchor_x + ang.sin() * cur_len,
                    ic.anchor_top_y + ang.cos() * cur_len,
                );
                let (dist, hit_frac) =
                    seg_seg_dist(prev, cursor, Vec2::new(ic.anchor_x, ic.anchor_top_y), tip);
                if dist <= cur_w * 0.65 + 6.0 {
                    if speed >= FAST_SWIPE_SPEED {
                        let impulse = Vec2::new(cursor_vel.x * 0.30, cursor_vel.y * 0.18);
                        top_snaps.push((i, impulse, hit_frac));
                    } else {
                        let push = (cursor_vel.x / 140.0).clamp(-4.5, 4.5);
                        let ic = &mut self.top_icicles[i];
                        ic.wobble_vel += push * (0.4 + 0.6 * hit_frac) * dt * 32.0;
                        ic.crack = (ic.crack + dt * (2.2 + speed / 130.0)).clamp(0.0, 1.0);
                        if ic.crack >= 1.0 {
                            let impulse = Vec2::new(cursor_vel.x * 0.35, 32.0);
                            top_snaps.push((i, impulse, hit_frac));
                        }
                    }
                }
            }
        }
        for (i, impulse, frac) in top_snaps {
            self.snap_top_icicle(i, impulse, frac);
        }

        let mut window_snaps = Vec::new();
        for i in 0..self.window_icicles.len() {
            let wi = self.window_icicles[i];
            if wi.falling || wi.growth < 0.30 {
                continue;
            }
            let cur_len = wi.base_length * wi.growth;
            let cur_w = wi.base_width * (0.48 + 0.52 * wi.growth);
            let ang = wi.base_angle + wi.wobble_angle;

            let clicked = left_clicked
                && (cursor.x - wi.anchor_x).abs() <= (cur_w * 1.1).max(11.0)
                && cursor.y >= wi.anchor_y - 4.0
                && cursor.y <= wi.anchor_y + cur_len + 8.0;

            if clicked {
                let dir = if cursor.x >= wi.anchor_x { -1.0 } else { 1.0 };
                let impulse = Vec2::new(dir * self.rng.range(45.0, 110.0), 32.0);
                window_snaps.push((i, impulse, 0.5));
                continue;
            }

            if speed >= 30.0 {
                let tip = Vec2::new(
                    wi.anchor_x + ang.sin() * cur_len,
                    wi.anchor_y + ang.cos() * cur_len,
                );
                let (dist, hit_frac) =
                    seg_seg_dist(prev, cursor, Vec2::new(wi.anchor_x, wi.anchor_y), tip);
                if dist <= cur_w * 0.7 + 5.0 {
                    if speed >= FAST_SWIPE_SPEED {
                        let impulse = Vec2::new(cursor_vel.x * 0.28, cursor_vel.y * 0.16);
                        window_snaps.push((i, impulse, hit_frac));
                    } else {
                        let push = (cursor_vel.x / 140.0).clamp(-4.0, 4.0);
                        let wi = &mut self.window_icicles[i];
                        wi.wobble_vel += push * (0.4 + 0.6 * hit_frac) * dt * 28.0;
                        wi.crack = (wi.crack + dt * 2.6).clamp(0.0, 1.0);
                        if wi.crack >= 1.0 {
                            let impulse = Vec2::new(cursor_vel.x * 0.32, 28.0);
                            window_snaps.push((i, impulse, hit_frac));
                        }
                    }
                }
            }
        }
        for (i, impulse, frac) in window_snaps {
            self.detach_window_icicle(i, impulse, frac);
        }
    }

    fn snap_top_icicle(&mut self, idx: usize, impulse: Vec2, hit_frac: f32) {
        if idx >= self.top_icicles.len() {
            return;
        }
        let ic = self.top_icicles[idx];
        if ic.state != IcicleState::Hanging || ic.growth < 0.30 {
            return;
        }

        let cur_len = ic.base_length * ic.growth;
        let cur_w = ic.base_width * (0.45 + 0.55 * ic.growth);
        let total_ang = ic.base_angle + ic.wobble_angle;
        let sn = total_ang.sin();
        let cs = total_ang.cos();
        let pivot_frac = 0.35;

        let fall_vx = (impulse.x * self.rng.range(0.72, 1.25)).clamp(-420.0, 420.0)
            + self.rng.range(-55.0, 55.0);
        let fall_vy = impulse.y.clamp(-60.0, 180.0) + self.rng.range(-15.0, 75.0);
        let torque = (hit_frac - 0.28) * (impulse.x / 115.0) * 4.8;
        let fall_ang_vel = (torque + self.rng.range(-4.6, 4.6)).clamp(-10.5, 10.5);

        {
            let ic = &mut self.top_icicles[idx];
            ic.fall_x = ic.anchor_x + sn * (cur_len * pivot_frac);
            ic.fall_y = ic.anchor_top_y + cs * (cur_len * pivot_frac);
            ic.fall_length = cur_len;
            ic.fall_width = cur_w;
            ic.fall_angle = total_ang;
            ic.fall_alpha = 1.0;
            ic.fall_vx = fall_vx;
            ic.fall_vy = fall_vy;
            ic.fall_ang_vel = fall_ang_vel;
            ic.state = IcicleState::Falling;
            ic.wobble_angle = 0.0;
            ic.wobble_vel = 0.0;
            ic.crack = 0.0;
            ic.cascade_delay = -1.0;
            ic.water_run = 0.0;
        }

        let pitch = (58.0 / cur_len.max(16.0)).clamp(0.72, 1.65);
        self.sounds.push(SoundEvent {
            kind: SoundEventKind::IcicleSnap,
            pitch_scale: pitch,
            intensity: 0.9,
        });

        let splinters = 4 + (cur_w / 4.5) as i32;
        for s in 0..splinters {
            let x = ic.anchor_x + self.rng.range(-cur_w * 0.4, cur_w * 0.4);
            let y = ic.anchor_top_y + self.rng.range(3.0, 10.0);
            let vx = fall_vx * 0.35 + self.rng.range(-95.0, 95.0);
            let vy = self.rng.range(-45.0, 55.0);
            let radius = self.rng.range(1.8, 4.0);
            let max_age = self.rng.range(0.35, 0.85);
            let kind = if s % 3 == 0 {
                DebrisKind::SnowMist
            } else {
                DebrisKind::IceShard
            };
            let tint = self.rng.range(0.45, 0.95);
            self.spawn_debris(x, y, vx, vy, radius, max_age, kind, tint);
        }

        for j in 0..self.top_icicles.len() {
            if j == idx || self.top_icicles[j].state != IcicleState::Hanging {
                continue;
            }
            let dx = self.top_icicles[j].anchor_x - ic.anchor_x;
            let dist = dx.abs();
            if dist < NEIGHBOR_RADIUS {
                let push = (1.0 - dist / NEIGHBOR_RADIUS) * if dx >= 0.0 { 1.0 } else { -1.0 };
                let bump = push * self.rng.range(1.6, 3.4);
                let target = &mut self.top_icicles[j];
                target.wobble_vel += bump;
            }
        }

        for d in &mut self.drops {
            if d.icicle == idx {
                if d.phase == DropPhase::GrowingAtTip && d.grow_progress > 0.05 {
                    d.phase = DropPhase::Falling;
                    d.vx = fall_vx * 0.4;
                    d.vy = d.vy.max(45.0);
                } else if d.phase == DropPhase::RunningDown {
                    d.phase = DropPhase::Cooldown;
                    d.cooldown = self.rng.range(2.0, 6.0);
                }
            }
        }
    }

    fn detach_window_icicle(&mut self, idx: usize, impulse: Vec2, hit_frac: f32) {
        if idx >= self.window_icicles.len() {
            return;
        }
        let wi = self.window_icicles[idx];
        if wi.falling {
            return;
        }

        let cur_len = wi.base_length * wi.growth;
        let cur_w = wi.base_width * (0.48 + 0.52 * wi.growth);
        let pivot_frac = 0.35;
        let ang = wi.base_angle + wi.wobble_angle;
        let sn = ang.sin();
        let cs = ang.cos();

        let fall_vx = (impulse.x * self.rng.range(0.65, 1.15)).clamp(-360.0, 360.0)
            + self.rng.range(-45.0, 45.0);
        let fall_vy = impulse.y.clamp(-50.0, 140.0) + self.rng.range(10.0, 55.0);
        let torque = (hit_frac - 0.3) * (impulse.x / 100.0) * 4.5;
        let fall_ang_vel = (torque + self.rng.range(-4.5, 4.5)).clamp(-11.0, 11.0);

        {
            let wi = &mut self.window_icicles[idx];
            wi.falling = true;
            wi.fall_x = wi.anchor_x + sn * (cur_len * pivot_frac);
            wi.fall_y = wi.anchor_y + cs * (cur_len * pivot_frac);
            wi.fall_length = cur_len;
            wi.fall_width = cur_w;
            wi.fall_angle = ang;
            wi.fall_vx = fall_vx;
            wi.fall_vy = fall_vy;
            wi.fall_ang_vel = fall_ang_vel;
        }

        self.sounds.push(SoundEvent {
            kind: SoundEventKind::IcicleSnap,
            pitch_scale: 1.35 + self.rng.range(0.0, 0.30),
            intensity: 0.75,
        });

        for s in 0..3 {
            let x = wi.anchor_x + self.rng.range(-cur_w * 0.4, cur_w * 0.4);
            let y = wi.anchor_y + self.rng.range(1.0, 5.0);
            let vx = fall_vx * 0.35 + self.rng.range(-65.0, 65.0);
            let vy = self.rng.range(-35.0, 35.0);
            let radius = self.rng.range(1.6, 3.2);
            let max_age = self.rng.range(0.30, 0.72);
            let kind = if s == 0 {
                DebrisKind::SnowMist
            } else {
                DebrisKind::IceShard
            };
            let tint = self.rng.range(0.45, 0.90);
            self.spawn_debris(x, y, vx, vy, radius, max_age, kind, tint);
        }

        for j in 0..self.window_icicles.len() {
            if j == idx || self.window_icicles[j].falling {
                continue;
            }
            if self.window_icicles[j].window_id != wi.window_id {
                continue;
            }
            let dx = self.window_icicles[j].anchor_x - wi.anchor_x;
            let dist = dx.abs();
            if dist < NEIGHBOR_RADIUS {
                let push = (1.0 - dist / NEIGHBOR_RADIUS) * if dx >= 0.0 { 1.0 } else { -1.0 };
                let bump = push * self.rng.range(1.4, 3.0);
                let target = &mut self.window_icicles[j];
                target.wobble_vel += bump;
            }
        }
    }

    fn update_top_icicles(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        dt: f32,
        cfg: &IciclesConfig,
    ) {
        let h = monitor.logical_height().max(1.0);
        let mut cascade_snaps = Vec::new();

        for i in 0..self.top_icicles.len() {
            match self.top_icicles[i].state {
                IcicleState::Hanging => {
                    let mut ic = self.top_icicles[i];
                    if ic.cascade_delay >= 0.0 {
                        ic.cascade_delay -= dt;
                        ic.wobble_vel += self.rng.range(-18.0, 18.0) * dt;
                        if ic.cascade_delay <= 0.0 {
                            cascade_snaps.push(i);
                        }
                    }
                    if ic.growth < 1.0 {
                        ic.growth = (ic.growth + dt / ic.regrow_duration.max(2.0)).min(1.0);
                    }
                    let sway_force =
                        cfg.wind_x * 0.05 + (self.time * 0.75 + ic.seed * 2.3).sin() * 14.0;
                    ic.wobble_vel += sway_force * dt;
                    let spring_acc = -145.0 * ic.wobble_angle - 7.8 * ic.wobble_vel;
                    ic.wobble_vel += spring_acc * dt;
                    ic.wobble_angle = (ic.wobble_angle + ic.wobble_vel * dt).clamp(-0.45, 0.45);
                    if ic.cascade_delay < 0.0 && ic.crack > 0.0 {
                        ic.crack = (ic.crack - dt * 0.45).max(0.0);
                    }
                    self.top_icicles[i] = ic;
                }
                IcicleState::Falling => {
                    let mut ic = self.top_icicles[i];
                    let prev_low = ic.fall_y + ic.fall_angle.cos().abs() * (ic.fall_length * 0.55);
                    ic.fall_vy += TOP_GRAVITY * dt;
                    ic.fall_x += ic.fall_vx * dt;
                    ic.fall_y += ic.fall_vy * dt;
                    ic.fall_angle += ic.fall_ang_vel * dt;
                    let low = ic.fall_y + ic.fall_angle.cos().abs() * (ic.fall_length * 0.55);

                    let hit = window_top_hit(
                        windows,
                        monitor,
                        ic.fall_x,
                        prev_low,
                        low,
                        ic.fall_width * 0.5,
                    );
                    let mut shattered = false;
                    if let Some(hit) = hit {
                        self.shatter_icicle(
                            Vec2::new(ic.fall_x, hit.local_y),
                            ic.fall_vx,
                            ic.fall_width,
                            ic.fall_length,
                            Some(hit.id),
                        );
                        shattered = true;
                    } else if low >= h - 4.0 {
                        self.shatter_icicle(
                            Vec2::new(ic.fall_x, h - 4.0),
                            ic.fall_vx,
                            ic.fall_width,
                            ic.fall_length,
                            None,
                        );
                        shattered = true;
                    }

                    let out_of_bounds = ic.fall_x < -120.0
                        || ic.fall_x > monitor.logical_width() + 120.0
                        || ic.fall_y > h + 140.0;
                    if shattered || out_of_bounds {
                        let cooldown = self.rng.range(7.0, 16.0);
                        let duration = self.rng.range(12.0, 22.0);
                        ic.state = IcicleState::Regrowing;
                        ic.growth = 0.0;
                        ic.regrow_cooldown = cooldown;
                        ic.regrow_duration = duration;
                        ic.wobble_angle = 0.0;
                        ic.wobble_vel = 0.0;
                        ic.crack = 0.0;
                    }
                    self.top_icicles[i] = ic;
                }
                IcicleState::Regrowing => {
                    let mut ic = self.top_icicles[i];
                    ic.regrow_cooldown -= dt;
                    if ic.regrow_cooldown <= 0.0 {
                        ic.state = IcicleState::Hanging;
                        ic.growth = 0.08;
                        ic.wobble_angle = 0.0;
                        ic.wobble_vel = 0.0;
                        ic.crack = 0.0;
                    }
                    self.top_icicles[i] = ic;
                }
            }
        }

        for i in cascade_snaps {
            let vx = self.rng.range(-55.0, 75.0);
            self.snap_top_icicle(i, Vec2::new(vx, 30.0), 0.55);
        }
    }

    fn update_window_icicles(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        dt: f32,
        cfg: &IciclesConfig,
    ) {
        let mut detach = Vec::new();

        for i in 0..self.window_icicles.len() {
            let mut wi = self.window_icicles[i];
            if wi.falling {
                continue;
            }

            let owner = windows.iter().find(|w| w.id == wi.window_id);
            let Some(owner) = owner else {
                detach.push((i, Vec2::new(0.0, 15.0), 0.4));
                continue;
            };

            let segs = visible_top_edge_segments(windows, owner);
            let global_anchor = owner.x as f32 + wi.offset_x;
            let exposed = segs
                .iter()
                .any(|&(a, b)| global_anchor >= a as f32 && global_anchor < b as f32);
            if !exposed {
                wi.anchor_x = global_anchor - monitor.x as f32;
                wi.anchor_y = owner.y as f32 - monitor.y as f32 + 1.8;
                wi.z_order = owner.z_order;
                self.window_icicles[i] = wi;
                detach.push((i, Vec2::new(0.0, 22.0), 0.35));
                continue;
            }

            wi.anchor_x = owner.x as f32 - monitor.x as f32 + wi.offset_x;
            wi.anchor_y = owner.y as f32 - monitor.y as f32 + 1.8;
            wi.z_order = owner.z_order;
            if wi.growth < 1.0 {
                wi.growth = (wi.growth + dt * 0.17).min(1.0);
            }

            let mut should_break = false;
            if let Some(motion) = self.window_motion.get(&owner.id) {
                if motion.smooth_acc.length() > cfg.shake_accel_px
                    && motion.vel.length() > cfg.shake_speed_px
                {
                    should_break = true;
                } else if motion.smooth_acc.x.abs() > 120.0 {
                    wi.wobble_vel += (-motion.smooth_acc.x / 1400.0).clamp(-3.5, 3.5) * dt * 15.0;
                }
            }

            let spring_acc = -165.0 * wi.wobble_angle - 8.2 * wi.wobble_vel;
            let sway_force = cfg.wind_x * 0.05 + (self.time * 0.9 + wi.seed * 1.7).sin() * 12.0;
            wi.wobble_vel += sway_force * dt;
            wi.wobble_vel += spring_acc * dt;
            wi.wobble_angle = (wi.wobble_angle + wi.wobble_vel * dt).clamp(-0.42, 0.42);
            if wi.crack > 0.0 {
                wi.crack = (wi.crack - dt * 0.45).max(0.0);
            }
            self.window_icicles[i] = wi;

            if should_break {
                detach.push((i, Vec2::new(0.0, 22.0), 0.4));
            }
        }

        for (i, impulse, frac) in detach {
            if i < self.window_icicles.len() && !self.window_icicles[i].falling {
                self.detach_window_icicle(i, impulse, frac);
            }
        }

        let h = monitor.logical_height().max(1.0);
        let mut remove = Vec::new();
        for i in 0..self.window_icicles.len() {
            let mut wi = self.window_icicles[i];
            if !wi.falling {
                continue;
            }
            let prev_low = wi.fall_y + wi.fall_angle.cos().abs() * (wi.fall_length * 0.55);
            wi.fall_vy += WINDOW_GRAVITY * dt;
            wi.fall_x += wi.fall_vx * dt;
            wi.fall_y += wi.fall_vy * dt;
            wi.fall_angle += wi.fall_ang_vel * dt;
            let low = wi.fall_y + wi.fall_angle.cos().abs() * (wi.fall_length * 0.55);

            let hit = window_top_hit(
                windows,
                monitor,
                wi.fall_x,
                prev_low,
                low,
                wi.fall_width * 0.5,
            );
            let mut shattered = false;
            if let Some(hit) = hit {
                self.shatter_icicle(
                    Vec2::new(wi.fall_x, hit.local_y),
                    wi.fall_vx,
                    wi.fall_width,
                    wi.fall_length,
                    Some(hit.id),
                );
                shattered = true;
            } else if low >= h - 4.0 {
                self.shatter_icicle(
                    Vec2::new(wi.fall_x, h - 4.0),
                    wi.fall_vx,
                    wi.fall_width,
                    wi.fall_length,
                    None,
                );
                shattered = true;
            }

            let out_of_bounds = wi.fall_x < -80.0
                || wi.fall_x > monitor.logical_width() + 80.0
                || wi.fall_y > h + 90.0;
            if shattered || out_of_bounds {
                remove.push(i);
            } else {
                self.window_icicles[i] = wi;
            }
        }
        for i in remove.into_iter().rev() {
            self.window_icicles.swap_remove(i);
        }
    }

    fn update_drops(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        dt: f32,
        cfg: &IciclesConfig,
        light: Option<&dyn Fn(f32, f32) -> LightSample>,
    ) {
        self.drop_instances.clear();
        for ic in &mut self.top_icicles {
            ic.water_run = 0.0;
        }
        if !cfg.drops_enabled {
            self.drops.clear();
            return;
        }
        if self.drops.is_empty() {
            self.build_drops();
        }
        if self.drops.is_empty() {
            return;
        }

        let h = monitor.logical_height().max(1.0);
        let scale = monitor.scale_factor.max(0.25);
        let mut splashes = Vec::new();

        for di in 0..self.drops.len() {
            let ic_idx = self.drops[di].icicle;
            if ic_idx >= self.top_icicles.len() {
                continue;
            }
            let ic = self.top_icicles[ic_idx];
            let cur_len = ic.base_length * ic.growth;
            let total_ang = ic.base_angle + ic.wobble_angle;
            let tip_x = ic.anchor_x + total_ang.sin() * (cur_len - 1.5);
            let tip_y = ic.anchor_top_y + total_ang.cos() * (cur_len - 1.5);

            let sample = light
                .map(|f| f(ic.anchor_x, ic.anchor_top_y + cur_len * 0.5))
                .unwrap_or_default();
            let warmth = 1.0 + sample.intensity * 0.65;
            let tint = [
                sample.color[0] * sample.intensity * 0.6,
                sample.color[1] * sample.intensity * 0.6,
                sample.color[2] * sample.intensity * 0.6,
            ];
            let mut d = self.drops[di];
            let mut show = false;
            let mut water = 0.0f32;
            d.tint = tint;

            match d.phase {
                DropPhase::Cooldown => {
                    if ic.state == IcicleState::Hanging && ic.growth >= 0.78 {
                        d.cooldown -= dt * warmth;
                        if d.cooldown <= 0.0 {
                            d.phase = DropPhase::RunningDown;
                            d.run_progress = 0.14;
                            d.run_duration = self.rng.range(0.65, 1.20);
                        }
                    }
                }
                DropPhase::RunningDown => {
                    if ic.state != IcicleState::Hanging || ic.growth < 0.78 {
                        d.phase = DropPhase::Cooldown;
                        d.cooldown = self.rng.range(2.0, 6.0);
                    } else {
                        d.run_progress += dt / d.run_duration.max(0.25);
                        water = d.run_progress.clamp(0.0, 1.0);
                        if d.run_progress >= 1.0 {
                            d.phase = DropPhase::GrowingAtTip;
                            d.grow_progress = 0.0;
                            d.grow_duration = self.rng.range(1.3, 2.5);
                        }
                    }
                }
                DropPhase::GrowingAtTip => {
                    if ic.state != IcicleState::Hanging || ic.growth < 0.78 {
                        d.phase = DropPhase::Cooldown;
                        d.grow_progress = 0.0;
                    } else {
                        d.grow_progress += (dt * warmth) / d.grow_duration.max(0.4);
                        let g = d.grow_progress.clamp(0.0, 1.0);
                        d.x = tip_x;
                        d.y = tip_y + g * 3.0;
                        d.radius = 1.3 + 2.2 * g;
                        water = 0.96;
                        show = true;
                        if d.grow_progress >= 1.0 {
                            d.phase = DropPhase::Falling;
                            d.vx = 0.0;
                            d.vy = 26.0;
                        }
                    }
                }
                DropPhase::Falling => {
                    let prev_y = d.y;
                    d.vy += WATER_GRAVITY * dt;
                    d.x += d.vx * dt;
                    d.y += d.vy * dt;

                    let hit = window_top_hit(windows, monitor, d.x, prev_y, d.y, d.radius.max(1.0));
                    if let Some(hit) = hit {
                        splashes.push((Vec2::new(d.x, hit.local_y), d.vx));
                        d.phase = DropPhase::Cooldown;
                        d.grow_progress = 0.0;
                        d.run_progress = 0.0;
                        d.cooldown = self.rng.range(3.5, 11.5);
                    } else if d.y >= h - 3.0 {
                        splashes.push((Vec2::new(d.x, h - 3.0), d.vx));
                        d.phase = DropPhase::Cooldown;
                        d.grow_progress = 0.0;
                        d.run_progress = 0.0;
                        d.cooldown = self.rng.range(3.5, 11.5);
                    } else if d.x < -40.0 || d.x > monitor.logical_width() + 40.0 {
                        d.phase = DropPhase::Cooldown;
                        d.grow_progress = 0.0;
                        d.run_progress = 0.0;
                        d.cooldown = self.rng.range(3.5, 11.5);
                    } else {
                        show = true;
                    }
                }
            }

            if ic_idx < self.top_icicles.len() {
                self.top_icicles[ic_idx].water_run = water;
            }
            if show && d.phase != DropPhase::Cooldown {
                self.drop_instances.push(GpuDropInstance {
                    x: d.x * scale,
                    y: d.y * scale,
                    radius: d.radius * scale,
                    stretch: if d.phase == DropPhase::Falling {
                        (1.35 + d.vy / 270.0).clamp(1.35, 2.45)
                    } else {
                        1.15 + 0.40 * d.grow_progress.clamp(0.0, 1.0)
                    },
                    alpha: if d.phase == DropPhase::Falling {
                        0.90
                    } else {
                        smoothstep(0.0, 0.25, d.grow_progress.clamp(0.0, 1.0)) * 0.92
                    },
                    tint_r: if d.phase == DropPhase::Falling {
                        d.tint[0] * 0.65
                    } else {
                        d.tint[0]
                    },
                    tint_g: if d.phase == DropPhase::Falling {
                        d.tint[1] * 0.65
                    } else {
                        d.tint[1]
                    },
                    tint_b: if d.phase == DropPhase::Falling {
                        d.tint[2] * 0.65
                    } else {
                        d.tint[2]
                    },
                });
            }
            self.drops[di] = d;
        }

        for (pos, vx) in splashes {
            self.spawn_water_splash(pos, vx);
        }
    }

    fn spawn_water_splash(&mut self, pos: Vec2, drop_vx: f32) {
        for i in 0..4 {
            let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
            let vx = drop_vx * 0.25 + dir * self.rng.range(28.0, 92.0);
            let vy = -self.rng.range(48.0, 128.0);
            let x = pos.x + self.rng.range(-2.5, 2.5);
            let y = pos.y - 1.5;
            let radius = self.rng.range(1.3, 2.5);
            let max_age = self.rng.range(0.24, 0.50);
            self.spawn_debris(x, y, vx, vy, radius, max_age, DebrisKind::Water, 0.5);
        }
    }

    fn shatter_icicle(
        &mut self,
        impact: Vec2,
        fall_vx: f32,
        fall_width: f32,
        fall_length: f32,
        window_id: Option<u64>,
    ) {
        let size_scale = (fall_length / 48.0).clamp(0.55, 1.45);
        let pitch = (52.0 / fall_length.max(16.0)).clamp(0.72, 1.65);
        self.sounds.push(SoundEvent {
            kind: SoundEventKind::IcicleShatter,
            pitch_scale: pitch,
            intensity: size_scale,
        });

        let big_chunks = if fall_length >= 38.0 { 3 } else { 2 };
        for c in 0..big_chunks {
            let dir = if c == 0 {
                -1.0
            } else if c == 1 {
                1.0
            } else {
                self.rng.range(-0.6, 0.6)
            };
            let x = impact.x + self.rng.range(-fall_width * 0.5, fall_width * 0.5);
            let y = impact.y - self.rng.range(2.0, 7.0);
            let vx = fall_vx * 0.35 + dir * self.rng.range(75.0, 185.0);
            let vy = -self.rng.range(95.0, 225.0);
            let radius = self.rng.range(5.2, 9.2) * size_scale;
            let max_age = self.rng.range(0.68, 1.25);
            let tint = self.rng.range(0.55, 1.0);
            self.spawn_debris(x, y, vx, vy, radius, max_age, DebrisKind::IceShard, tint);
        }

        let shard_count = ((fall_length / 7.5) as i32 + 3).clamp(4, 12);
        for _ in 0..shard_count {
            let x = impact.x + self.rng.range(-fall_width * 0.6, fall_width * 0.6);
            let y = impact.y - self.rng.range(1.0, 6.0);
            let vx = fall_vx * 0.28 + self.rng.range(-220.0, 220.0);
            let vy = -self.rng.range(60.0, 255.0);
            let radius = self.rng.range(2.0, 4.8) * size_scale;
            let max_age = self.rng.range(0.42, 1.0);
            let tint = self.rng.range(0.50, 1.0);
            self.spawn_debris(x, y, vx, vy, radius, max_age, DebrisKind::IceShard, tint);
        }

        for _ in 0..4 {
            let x = impact.x + self.rng.range(-8.0, 8.0);
            let y = impact.y - self.rng.range(1.0, 5.0);
            let vx = fall_vx * 0.2 + self.rng.range(-85.0, 85.0);
            let vy = -self.rng.range(25.0, 95.0);
            let radius = self.rng.range(4.5, 8.5);
            let max_age = self.rng.range(0.38, 0.78);
            let tint = self.rng.range(0.75, 0.96);
            self.spawn_debris(x, y, vx, vy, radius, max_age, DebrisKind::SnowMist, tint);
        }

        self.impacts.push(IcicleImpact {
            x: impact.x,
            y: impact.y,
            window_id,
            crater_width: 18.0 * size_scale,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_debris(
        &mut self,
        x: f32,
        y: f32,
        vx: f32,
        vy: f32,
        radius: f32,
        max_age: f32,
        kind: DebrisKind,
        tint: f32,
    ) {
        let rot_speed = if kind == DebrisKind::IceShard {
            self.rng.range(-10.5, 10.5)
        } else {
            self.rng.range(-4.2, 4.2)
        };
        let piece = DebrisPiece {
            x,
            y,
            vx,
            vy,
            radius,
            rotation: self.rng.range(0.0, std::f32::consts::TAU),
            rot_speed,
            age: 0.0,
            max_age,
            kind,
            seed: self.rng.range(0.0, 10.0),
            tint,
            bounced: false,
        };
        if self.debris.len() < MAX_DEBRIS {
            self.debris.push(piece);
        } else {
            let mut oldest = 0;
            let mut best_ratio = -1.0;
            for (i, d) in self.debris.iter().enumerate() {
                let ratio = d.age / d.max_age.max(0.01);
                if ratio > best_ratio {
                    best_ratio = ratio;
                    oldest = i;
                }
            }
            self.debris[oldest] = piece;
        }
    }

    fn update_debris(&mut self, monitor: &MonitorInfo, windows: &[WindowRect], dt: f32) {
        self.debris_instances.clear();
        let h = monitor.logical_height().max(1.0);
        let scale = monitor.scale_factor.max(0.25);
        let mut i = 0;

        while i < self.debris.len() {
            let mut d = self.debris[i];
            d.age += dt;
            if d.age >= d.max_age || d.y > h + 40.0 {
                self.debris.swap_remove(i);
                continue;
            }

            let prev_y = d.y;
            let is_water = d.kind == DebrisKind::Water;
            let is_shard = d.kind == DebrisKind::IceShard;

            if is_water {
                d.vy += DEBRIS_GRAVITY_WATER * dt;
                d.vx *= (-1.2f32 * dt).exp();
            } else if is_shard {
                d.vx *= (-0.55f32 * dt).exp();
                d.vy += DEBRIS_GRAVITY_SHARD * dt;
            } else {
                let is_mist = d.tint > 0.62;
                let gravity = if is_mist { 110.0 } else { 290.0 };
                let drag = if is_mist { 3.8 } else { 2.3 };
                let blend = 1.0 - (-drag * dt).exp();
                d.vx += (0.0 - d.vx) * blend;
                d.vy += ((gravity / drag) - d.vy) * (blend * 0.55) + gravity * dt * 0.45;
                d.rot_speed *= 1.0 - (0.6 * dt).min(0.5);
            }

            d.x += d.vx * dt;
            d.y += d.vy * dt;
            d.rotation += d.rot_speed * dt;

            if is_shard
                && d.vy > 0.0
                && !d.bounced
                && d.age > 0.10
                && let Some(hit) = window_top_hit(windows, monitor, d.x, prev_y, d.y, d.radius)
            {
                d.y = hit.local_y - d.radius;
                d.vy = -d.vy * 0.36;
                d.vx *= 0.72;
                d.rot_speed *= 0.65;
                d.bounced = true;
            }
            if is_shard && !d.bounced && d.y >= h - d.radius {
                d.y = h - d.radius;
                d.vy = -d.vy * 0.36;
                d.vx *= 0.68;
                d.rot_speed *= 0.6;
                d.bounced = true;
            }

            let life_t = (d.age / d.max_age.max(0.01)).clamp(0.0, 1.0);
            let fade = 1.0 - smoothstep(0.48, 1.0, life_t);
            let radius = if is_shard {
                d.radius
            } else if is_water {
                d.radius * (1.0 - life_t * 0.35)
            } else {
                d.radius
                    * if d.tint > 0.62 {
                        1.0 + life_t * 0.35
                    } else {
                        1.0 - life_t * 0.20
                    }
            };
            let alpha = fade
                * if is_shard {
                    0.94
                } else if is_water {
                    0.92
                } else {
                    0.88
                };

            self.debris_instances.push(GpuDebrisInstance {
                x: d.x * scale,
                y: d.y * scale,
                radius: radius * scale,
                rotation: d.rotation,
                alpha,
                kind: d.kind.as_f32(),
                seed: d.seed,
                tint: d.tint,
            });

            self.debris[i] = d;
            i += 1;
        }
    }

    fn emit_instances(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        cfg: &IciclesConfig,
        light: Option<&dyn Fn(f32, f32) -> LightSample>,
    ) {
        self.icicle_instances.clear();
        let scale = monitor.scale_factor.max(0.25);

        for ic in &self.top_icicles {
            if !cfg.screen_icicles_enabled {
                break;
            }
            let cur_len = ic.base_length * ic.growth;
            let cur_w = ic.base_width * (0.45 + 0.55 * ic.growth);
            let ang = ic.base_angle + ic.wobble_angle;
            match ic.state {
                IcicleState::Hanging => {
                    if cur_len > 2.0 {
                        let (l1, l2) =
                            sample_lights(light, cfg, ic.anchor_x, ic.anchor_top_y + cur_len * 0.5);
                        self.icicle_instances.push(make_icicle_gpu(
                            ic.anchor_x,
                            ic.anchor_top_y,
                            cur_w,
                            cur_len,
                            ic.seed,
                            ic.shimmer_phase,
                            ang,
                            0.0,
                            0.0,
                            ic.crack,
                            smoothstep(0.0, 0.18, ic.growth),
                            ic.water_run,
                            l1,
                            l2,
                            scale,
                        ));
                    }
                }
                IcicleState::Falling => {
                    let stub_len = (15.0f32).min(ic.base_length * 0.28);
                    let (l1, l2) =
                        sample_lights(light, cfg, ic.anchor_x, ic.anchor_top_y + stub_len * 0.5);
                    self.icicle_instances.push(make_icicle_gpu(
                        ic.anchor_x,
                        ic.anchor_top_y,
                        ic.base_width * 0.92,
                        stub_len,
                        ic.seed,
                        ic.shimmer_phase,
                        ic.base_angle,
                        0.0,
                        2.0,
                        0.0,
                        0.88,
                        0.0,
                        l1,
                        l2,
                        scale,
                    ));
                    let (fl1, fl2) =
                        sample_lights(light, cfg, ic.fall_x, ic.fall_y + ic.fall_length * 0.5);
                    self.icicle_instances.push(make_icicle_gpu(
                        ic.fall_x,
                        ic.fall_y,
                        ic.fall_width,
                        ic.fall_length,
                        ic.seed,
                        ic.shimmer_phase,
                        ic.fall_angle,
                        0.35,
                        1.0,
                        0.0,
                        ic.fall_alpha,
                        0.0,
                        fl1,
                        fl2,
                        scale,
                    ));
                }
                IcicleState::Regrowing => {
                    let stub_len = (14.0f32).min(ic.base_length * 0.26);
                    let (l1, l2) =
                        sample_lights(light, cfg, ic.anchor_x, ic.anchor_top_y + stub_len * 0.5);
                    self.icicle_instances.push(make_icicle_gpu(
                        ic.anchor_x,
                        ic.anchor_top_y,
                        ic.base_width * 0.90,
                        stub_len,
                        ic.seed,
                        ic.shimmer_phase,
                        ic.base_angle,
                        0.0,
                        2.0,
                        0.0,
                        0.75,
                        0.0,
                        l1,
                        l2,
                        scale,
                    ));
                }
            }
        }

        for wi in &self.window_icicles {
            let global_x = wi.anchor_x + monitor.x as f32;
            let global_y = wi.anchor_y + monitor.y as f32;
            if Self::is_window_occluded(windows, global_x, global_y, wi.z_order) {
                continue;
            }
            if wi.falling {
                let (l1, l2) =
                    sample_lights(light, cfg, wi.fall_x, wi.fall_y + wi.fall_length * 0.5);
                self.icicle_instances.push(make_icicle_gpu(
                    wi.fall_x,
                    wi.fall_y,
                    wi.fall_width,
                    wi.fall_length,
                    wi.seed,
                    wi.seed * 0.1,
                    wi.fall_angle,
                    0.35,
                    1.0,
                    0.0,
                    0.94,
                    0.0,
                    l1,
                    l2,
                    scale,
                ));
            } else {
                let cur_len = wi.base_length * wi.growth;
                let cur_w = wi.base_width * (0.48 + 0.52 * wi.growth);
                if cur_len <= 2.0 {
                    continue;
                }
                let (l1, l2) = sample_lights(light, cfg, wi.anchor_x, wi.anchor_y + cur_len * 0.5);
                self.icicle_instances.push(make_icicle_gpu(
                    wi.anchor_x,
                    wi.anchor_y,
                    cur_w,
                    cur_len,
                    wi.seed,
                    wi.seed * 0.1,
                    wi.base_angle + wi.wobble_angle,
                    0.0,
                    0.0,
                    wi.crack,
                    smoothstep(0.0, 0.25, wi.growth) * 0.94,
                    0.0,
                    l1,
                    l2,
                    scale,
                ));
            }
        }
    }
}

fn sample_lights(
    light: Option<&dyn Fn(f32, f32) -> LightSample>,
    cfg: &IciclesConfig,
    x: f32,
    y: f32,
) -> (LightSample, LightSample) {
    if !cfg.garland_enabled {
        return (LightSample::default(), LightSample::default());
    }
    match light {
        Some(sample) => (sample(x - 18.0, y), sample(x + 18.0, y)),
        None => (LightSample::default(), LightSample::default()),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_icicle_gpu(
    x: f32,
    y: f32,
    width: f32,
    length: f32,
    seed: f32,
    shimmer_phase: f32,
    angle: f32,
    pivot_frac: f32,
    broken: f32,
    crack: f32,
    alpha: f32,
    water_run: f32,
    l1: LightSample,
    l2: LightSample,
    scale: f32,
) -> GpuIcicleInstance {
    GpuIcicleInstance {
        x: x * scale,
        y: y * scale,
        width: width * scale,
        length: length * scale,
        seed,
        shimmer_phase,
        angle,
        pivot_frac,
        light_r: l1.color[0],
        light_g: l1.color[1],
        light_b: l1.color[2],
        light_amt: l1.intensity,
        light2_r: l2.color[0],
        light2_g: l2.color[1],
        light2_b: l2.color[2],
        light2_amt: l2.intensity * 0.7,
        broken,
        crack,
        alpha,
        water_run,
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn point_seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let denom = ab.length_squared().max(1e-6);
    let t = ((p - a).dot(ab) / denom).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

/// Distance between the cursor swipe and an icicle spine plus the hit fraction
/// along the icicle (0 = anchor, 1 = tip).
///
/// shortcut: the icicle spine is sampled at 17 points, which is exact enough for
/// 1-2 frame swipes; raise the sample count if very fast flicks start missing.
fn seg_seg_dist(a0: Vec2, a1: Vec2, b0: Vec2, b1: Vec2) -> (f32, f32) {
    let mut best = (f32::MAX, 0.5);
    for k in 0..=16 {
        let t = k as f32 / 16.0;
        let p = b0 + (b1 - b0) * t;
        let dist = point_seg_dist(p, a0, a1);
        if dist < best.0 {
            best = (dist, t);
        }
    }
    best
}

fn window_top_hit(
    windows: &[WindowRect],
    monitor: &MonitorInfo,
    x: f32,
    prev_y: f32,
    new_y: f32,
    radius: f32,
) -> Option<WindowHit> {
    let gx = x + monitor.x as f32;
    let mut best: Option<WindowHit> = None;

    for w in windows {
        if w.is_minimized
            || w.is_on_other_desktop
            || w.is_desktop_or_panel
            || w.width == 0
            || w.height == 0
            || is_own_overlay_class(&w.app_class)
        {
            continue;
        }
        let left = w.x as f32;
        let right = left + w.width as f32;
        if gx < left || gx > right {
            continue;
        }
        let top = w.y as f32;
        let local_top = top - monitor.y as f32;
        if prev_y <= local_top + radius && new_y >= local_top - radius {
            let probe = topmost_window_at(windows, gx as i32, (top + 1.0) as i32);
            if probe.map(|p| p.id) == Some(w.id) {
                let hit = WindowHit {
                    local_y: local_top,
                    id: w.id,
                    z_order: w.z_order,
                };
                if best.is_none_or(|b| hit.z_order > b.z_order) {
                    best = Some(hit);
                }
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            id: 1,
            name: "test".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 2.0,
            refresh_hz: 60.0,
        }
    }

    fn window(id: u64, x: i32, y: i32, width: u32, height: u32, z: u32) -> WindowRect {
        WindowRect {
            id,
            x,
            y,
            width,
            height,
            z_order: z,
            ..Default::default()
        }
    }

    fn cfg() -> IciclesConfig {
        IciclesConfig::default()
    }

    fn step(
        sim: &mut IciclesSim,
        windows: &[WindowRect],
        cursor: Vec2,
        vel: Vec2,
        clicked: bool,
    ) -> IciclesOutput {
        sim.step(&monitor(), windows, cursor, vel, clicked, 0.016, &cfg())
    }

    fn first_hanging(sim: &IciclesSim) -> TopIcicle {
        sim.top_icicles
            .iter()
            .copied()
            .find(|ic| ic.state == IcicleState::Hanging && ic.growth >= 0.30)
            .expect("generation must produce a hanging icicle")
    }

    #[test]
    fn gpu_struct_sizes_match_reference() {
        assert_eq!(std::mem::size_of::<GpuIcicleInstance>(), 80);
        assert_eq!(std::mem::size_of::<GpuDropInstance>(), 32);
        assert_eq!(std::mem::size_of::<GpuDebrisInstance>(), 32);
        assert_eq!(std::mem::size_of::<IciclePassUniforms>(), 32);
    }

    #[test]
    fn click_snaps_icicle_and_emits_snap_sound() {
        let mut sim = IciclesSim::with_seed(7);
        step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        let ic = first_hanging(&sim);
        let cursor = Vec2::new(ic.anchor_x, ic.anchor_top_y + ic.base_length * 0.5);
        let out = step(&mut sim, &[], cursor, Vec2::ZERO, true);

        let snapped = sim
            .top_icicles
            .iter()
            .any(|ic| ic.state == IcicleState::Falling);
        assert!(snapped, "click must snap an icicle");
        assert!(
            out.sounds
                .iter()
                .any(|s| s.kind == SoundEventKind::IcicleSnap),
            "snap must emit an IcicleSnap sound"
        );
    }

    #[test]
    fn fast_swipe_breaks_icicle() {
        let mut sim = IciclesSim::with_seed(11);
        step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        let ic = first_hanging(&sim);
        let cursor = Vec2::new(ic.anchor_x, ic.anchor_top_y + 8.0);
        let out = step(&mut sim, &[], cursor, Vec2::new(600.0, 0.0), false);
        assert!(
            sim.top_icicles
                .iter()
                .any(|ic2| ic2.state == IcicleState::Falling),
            "fast swipe must snap an icicle"
        );
        assert!(
            out.sounds
                .iter()
                .any(|s| s.kind == SoundEventKind::IcicleSnap)
        );
    }

    #[test]
    fn slow_swipe_accumulates_crack() {
        let mut sim = IciclesSim::with_seed(13);
        step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        let ic = first_hanging(&sim);
        let cursor = Vec2::new(ic.anchor_x, ic.anchor_top_y + 6.0);
        step(&mut sim, &[], cursor, Vec2::new(80.0, 0.0), false);
        assert!(
            sim.top_icicles.iter().any(|ic2| ic2.crack > 0.0),
            "slow swipe must accumulate a crack"
        );
    }

    #[test]
    fn drop_lifecycle_reaches_falling() {
        let mut sim = IciclesSim::with_seed(21);
        let mut reached = false;
        for _ in 0..2500 {
            step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
            if sim.drops.iter().any(|d| d.phase == DropPhase::Falling) {
                reached = true;
                break;
            }
        }
        assert!(reached, "a drop must eventually reach the Falling phase");
    }

    #[test]
    fn shatter_spawns_debris_and_impact() {
        let mut sim = IciclesSim::with_seed(31);
        step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        sim.snap_top_icicle(0, Vec2::new(20.0, 30.0), 0.5);
        sim.top_icicles[0].fall_x = 400.0;
        sim.top_icicles[0].fall_y = monitor().logical_height() - 2.0;
        sim.top_icicles[0].fall_vy = 600.0;
        let out = step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);

        assert!(!sim.debris.is_empty(), "shatter must spawn debris");
        assert!(!out.impacts.is_empty(), "shatter must emit an impact");
        assert!(
            out.sounds
                .iter()
                .any(|s| s.kind == SoundEventKind::IcicleShatter)
        );
    }

    #[test]
    fn drop_and_regrow_all_cycle_screen_icicles() {
        let mut sim = IciclesSim::with_seed(41);
        step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        sim.drop_all();
        for _ in 0..60 {
            step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        }
        assert!(
            sim.top_icicles
                .iter()
                .any(|ic| ic.state != IcicleState::Hanging)
        );

        sim.regrow_all();
        assert!(
            sim.top_icicles
                .iter()
                .all(|ic| ic.state == IcicleState::Hanging && ic.growth == 1.0)
        );
    }

    #[test]
    fn window_icicles_spawn_follow_and_break_on_close() {
        let mut sim = IciclesSim::with_seed(51);
        let mut win = window(77, 100, 200, 800, 500, 2);
        // Let the first window icicles grow a little.
        for _ in 0..120 {
            step(
                &mut sim,
                std::slice::from_ref(&win),
                Vec2::new(-100.0, -100.0),
                Vec2::ZERO,
                false,
            );
        }
        assert!(!sim.window_icicles.is_empty(), "window icicles must spawn");

        let before = sim.window_icicles[0].anchor_x;
        win.x += 1;
        step(
            &mut sim,
            std::slice::from_ref(&win),
            Vec2::new(-100.0, -100.0),
            Vec2::ZERO,
            false,
        );
        let after = sim
            .window_icicles
            .iter()
            .find(|w| !w.falling)
            .map(|w| w.anchor_x)
            .unwrap_or(before);
        assert!(
            (after - before - 1.0).abs() < 0.01,
            "window icicle must follow its window"
        );

        // Close the window; attached icicles must detach.
        step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        assert!(
            sim.window_icicles.iter().any(|w| w.falling) || sim.window_icicles.is_empty(),
            "closing a window must detach or clear its icicles"
        );
    }

    #[test]
    fn window_icicles_spawn_near_screen_top() {
        let mut sim = IciclesSim::with_seed(53);
        let win = window(78, 100, 32, 800, 500, 2);
        for _ in 0..120 {
            step(
                &mut sim,
                std::slice::from_ref(&win),
                Vec2::new(-100.0, -100.0),
                Vec2::ZERO,
                false,
            );
        }
        assert!(
            !sim.window_icicles.is_empty(),
            "windows just below a top panel must still grow icicles"
        );
    }

    #[test]
    fn max_length_caps_screen_and_window_icicles() {
        let mut sim = IciclesSim::with_seed(57);
        let win = window(79, 100, 200, 800, 500, 2);
        let mut config = cfg();
        config.max_length_px = 24.0;
        for _ in 0..180 {
            sim.step(
                &monitor(),
                std::slice::from_ref(&win),
                Vec2::new(-100.0, -100.0),
                Vec2::ZERO,
                false,
                0.016,
                &config,
            );
        }
        assert!(
            sim.top_icicles
                .iter()
                .all(|ic| ic.base_length <= 24.0 + 0.01)
        );
        assert!(!sim.window_icicles.is_empty());
        assert!(
            sim.window_icicles
                .iter()
                .all(|wi| wi.base_length <= 24.0 + 0.01)
        );

        config.max_length_px = 90.0;
        sim.step(
            &monitor(),
            std::slice::from_ref(&win),
            Vec2::new(-100.0, -100.0),
            Vec2::ZERO,
            false,
            0.016,
            &config,
        );
        let longest = sim
            .top_icicles
            .iter()
            .map(|ic| ic.base_length)
            .fold(0.0f32, f32::max);
        assert!(
            longest > 24.5,
            "slider changes must rescale existing icicles"
        );
    }

    #[test]
    fn window_icicle_hides_when_occluded() {
        let owner = window(1, 100, 200, 800, 500, 1);
        let mut cover = window(2, 300, 150, 300, 400, 2);
        assert!(IciclesSim::is_window_occluded(
            &[owner.clone(), cover.clone()],
            350.0,
            250.0,
            1
        ));
        cover.z_order = 0;
        assert!(!IciclesSim::is_window_occluded(
            &[owner, cover],
            350.0,
            250.0,
            1
        ));
    }

    #[test]
    fn projectile_hit_snaps_icicle_and_returns_event() {
        let mut sim = IciclesSim::with_seed(61);
        step(&mut sim, &[], Vec2::new(-100.0, -100.0), Vec2::ZERO, false);
        let ic = first_hanging(&sim);
        let pos = Vec2::new(ic.anchor_x, ic.anchor_top_y + 12.0);
        let prev = pos - Vec2::new(40.0, 0.0);
        let hit = sim.hit_by_projectile(pos, prev, 4.0, Vec2::new(900.0, 0.0));
        assert!(hit, "projectile must hit the icicle");
        assert!(
            sim.sounds
                .iter()
                .any(|s| s.kind == SoundEventKind::IcicleSnap)
        );
    }

    #[test]
    fn uniforms_scale_to_physical_pixels() {
        let sim = IciclesSim::with_seed(71);
        let u = sim.uniforms(&monitor(), true);
        assert_eq!(u.screen_size, [1920.0, 1080.0]);
        assert_eq!(u.dpi_scale, 2.0);
        assert_eq!(u.premultiplied, 1);
    }

    #[test]
    fn wgsl_shader_parses_and_validates() {
        let src = include_str!("../shaders/icicles_new.wgsl");
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("WGSL parse failed:\n{}", e.emit_to_string(src)));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("WGSL validation failed: {e:?}"));
    }
}
