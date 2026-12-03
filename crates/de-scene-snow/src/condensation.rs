//! Interactive glass condensation simulation (`Rg8Unorm` fog + moisture map).
//!
//! CPU simulation operates in logical monitor-local pixels on a coarse grid
//! (`CELL_LOGICAL = 6.0`, capped at `384 x 216` cells). Two `f32` fields:
//! - `fog`: frosted condensation density (`0..=1`), packed into channel R.
//! - `moisture`: pushed-aside moisture / wet rim (`0..=1`), packed into channel G.
//!
//! Features:
//! - Slow buildup toward zone-aware organic target map (accelerated in rain).
//! - Cursor finger-wiping along interpolated segments with a Wayland hover speed threshold
//!   and a wet meniscus rim deposited around the trail (biased toward the bottom edge).
//! - Narrow transparent trail carving from sliding rain drops (`carve_drop_trails`).
//! - Condensation drip spawning (`take_spawned_drops`) when local moisture or dense fog
//!   exceeds threshold, discharging excess moisture and tagging the topmost window.
//! - Zero-upload idle optimization: when `max_delta < 1e-4` and no wipes/drips occurred,
//!   `bytes` is not repacked and `dirty` remains `false`.

use bytemuck::{Pod, Zeroable};
use de_core::config::CondensationConfig;
use de_core::policy::is_own_overlay_class;
use de_core::types::{CondensationZone, MonitorInfo, WindowRect};
use glam::Vec2;

/// Logical pixel size per simulation cell before applying the grid cap.
pub const CELL_LOGICAL: f32 = 6.0;
/// Maximum horizontal grid cells per monitor.
pub const MAX_GRID_W: usize = 384;
/// Maximum vertical grid cells per monitor.
pub const MAX_GRID_H: usize = 216;

/// Embedded WGSL source for the condensation fullscreen pass.
pub const CONDENSATION_WGSL: &str = include_str!("../shaders/condensation.wgsl");

/// Minimum cursor hover speed (logical px/s) required to wipe without `left_down`.
const HOVER_WIPE_SPEED_THRESHOLD: f32 = 55.0;
/// Cursor hover speed (logical px/s) that reaches full hover wipe strength.
const HOVER_WIPE_SPEED_FULL: f32 = 320.0;
/// Maximum segment substeps for cursor wiping.
const MAX_WIPE_SUBSTEPS: usize = 12;
/// Ignore segment interpolation when cursor teleports farther than this (logical px).
const MAX_CURSOR_JUMP_LOGICAL: f32 = 320.0;
/// Moisture threshold above which excess water condenses into a sliding drip.
const MOISTURE_DRIP_THRESHOLD: f32 = 0.78;
/// Dense fog threshold for probabilistic spontaneous drip nucleation.
const FOG_DRIP_THRESHOLD: f32 = 0.85;
/// Delta epsilon below which the simulation is considered idle (no repack/upload).
const IDLE_DELTA_EPS: f32 = 1e-4;
/// Maximum queued drops retained if the caller does not drain every frame.
const MAX_QUEUED_DROPS: usize = 64;

/// Cursor state in logical monitor-local coordinates for finger-wiping condensation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CondensationCursor {
    pub pos_logical: Vec2,
    pub vel_logical: Vec2,
    pub left_down: bool,
}

/// Summary flags produced by [`CondensationSim::step`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CondensationStepOutput {
    pub wiped: bool,
    pub active_buildup: bool,
}

/// Sliding raindrop segment used to carve a narrow transparent track through condensation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CondensationWipeTrail {
    pub prev_pos_logical: Vec2,
    pub cur_pos_logical: Vec2,
    pub radius_logical: f32,
    pub window_id: Option<u64>,
}

/// Newly formed condensation drip emitted for injection into `RainSim`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CondensationDrip {
    pub pos_logical: Vec2,
    pub radius: f32,
    pub window_id: Option<u64>,
}

/// GPU uniform buffer for `condensation.wgsl` (64 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct CondensationUniforms {
    pub screen_size: [f32; 2],
    pub dpi: f32,
    pub time: f32,
    pub density: f32,
    pub blur_strength: f32,
    pub zone_mode: u32,
    pub has_backdrop: u32,
    pub premultiplied: u32,
    pub time_of_day_tint: f32,
    pub time_of_day_hour: f32,
    pub monitor_seed: f32,
    pub window_count: u32,
    pub garland_enabled: u32,
    pub bulb_count: u32,
    pub backdrop_is_live: u32,
}

/// Converts [`CondensationZone`] to the shader `zone_mode` integer (`0..=3`).
pub fn zone_mode_u32(zone: CondensationZone) -> u32 {
    match zone {
        CondensationZone::Edges => 0,
        CondensationZone::Windows => 1,
        CondensationZone::WallpaperOnly => 2,
        CondensationZone::Fullscreen => 3,
    }
}

/// Per-monitor CPU condensation grid simulation.
pub struct CondensationSim {
    grid_w: usize,
    grid_h: usize,
    logical_w: f32,
    logical_h: f32,
    cell_w: f32,
    cell_h: f32,
    fog: Vec<f32>,
    moisture: Vec<f32>,
    /// Tracks freshly wiped cells (`0..=1`) so refogging respects `cfg.refog_rate`.
    wipe_memory: Vec<f32>,
    target_cache: Vec<f32>,
    cached_zone: Option<CondensationZone>,
    cached_density: f32,
    bytes: Vec<u8>,
    dirty: bool,
    ready: bool,
    has_any_content: bool,
    prev_cursor: Option<Vec2>,
    spawned_drops: Vec<CondensationDrip>,
    spontaneous_drip_cooldown: f32,
    monitor_seed: f32,
    rng_state: u32,
}

impl Default for CondensationSim {
    fn default() -> Self {
        Self::new()
    }
}

impl CondensationSim {
    pub fn new() -> Self {
        Self {
            grid_w: 0,
            grid_h: 0,
            logical_w: 0.0,
            logical_h: 0.0,
            cell_w: CELL_LOGICAL,
            cell_h: CELL_LOGICAL,
            fog: Vec::new(),
            moisture: Vec::new(),
            wipe_memory: Vec::new(),
            target_cache: Vec::new(),
            cached_zone: None,
            cached_density: -1.0,
            bytes: Vec::new(),
            dirty: true,
            ready: false,
            has_any_content: false,
            prev_cursor: None,
            spawned_drops: Vec::new(),
            spontaneous_drip_cooldown: 0.0,
            monitor_seed: 1.0,
            rng_state: 0x9E37_79B9,
        }
    }

    /// Rebuilds the simulation grid when the monitor's logical dimensions change.
    pub fn ensure_size(&mut self, monitor: &MonitorInfo) {
        let logical_w = monitor.logical_width().max(2.0);
        let logical_h = monitor.logical_height().max(2.0);
        let mut cell = CELL_LOGICAL;
        if logical_w / cell > MAX_GRID_W as f32 {
            cell = logical_w / MAX_GRID_W as f32;
        }
        if logical_h / cell > MAX_GRID_H as f32 {
            cell = logical_h / MAX_GRID_H as f32;
        }
        let grid_w = ((logical_w / cell).ceil() as usize).clamp(1, MAX_GRID_W);
        let grid_h = ((logical_h / cell).ceil() as usize).clamp(1, MAX_GRID_H);

        if self.ready
            && self.grid_w == grid_w
            && self.grid_h == grid_h
            && (self.logical_w - logical_w).abs() < 0.5
            && (self.logical_h - logical_h).abs() < 0.5
        {
            return;
        }

        let len = grid_w * grid_h;
        self.grid_w = grid_w;
        self.grid_h = grid_h;
        self.logical_w = logical_w;
        self.logical_h = logical_h;
        self.cell_w = (logical_w / grid_w as f32).max(0.5);
        self.cell_h = (logical_h / grid_h as f32).max(0.5);

        self.fog.resize(len, 0.0);
        self.fog.fill(0.0);
        self.moisture.resize(len, 0.0);
        self.moisture.fill(0.0);
        self.wipe_memory.resize(len, 0.0);
        self.wipe_memory.fill(0.0);
        self.target_cache.resize(len, 0.0);
        self.target_cache.fill(0.0);
        self.cached_zone = None;
        self.cached_density = -1.0;

        self.bytes.resize(len * 2, 0);
        self.bytes.fill(0);
        self.prev_cursor = None;
        self.spawned_drops.clear();
        self.spontaneous_drip_cooldown = 0.0;

        let seed_u32 = seed_for_monitor(monitor);
        self.rng_state = seed_u32;
        self.monitor_seed = ((seed_u32 & 0xFFFF) as f32 / 65535.0) * 10.0 + 0.5;
        self.has_any_content = false;
        self.ready = true;
        self.dirty = true;
    }

    pub fn grid_size(&self) -> (u32, u32) {
        (self.grid_w as u32, self.grid_h as u32)
    }

    /// Packed `Rg8Unorm` texture bytes (`2 * grid_w * grid_h`), R = fog, G = moisture.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn monitor_seed(&self) -> f32 {
        self.monitor_seed
    }

    /// Resets `fog` and `moisture` to `0` and marks the texture dirty (`ClearCondensation` IPC).
    pub fn clear(&mut self) {
        self.fog.fill(0.0);
        self.moisture.fill(0.0);
        self.wipe_memory.fill(0.0);
        self.bytes.fill(0);
        self.spawned_drops.clear();
        self.prev_cursor = None;
        self.has_any_content = false;
        self.dirty = true;
    }

    /// Advances fog buildup/refog, moisture settling, cursor wiping, and drip nucleation.
    pub fn step(
        &mut self,
        dt: f32,
        cfg: &CondensationConfig,
        has_rain: bool,
        cursor: Option<CondensationCursor>,
        windows: &[WindowRect],
        monitor: &MonitorInfo,
    ) -> CondensationStepOutput {
        self.ensure_size(monitor);
        if !self.ready {
            return CondensationStepOutput::default();
        }

        if !cfg.enabled {
            self.prev_cursor = None;
            if self.has_any_content {
                self.clear();
            }
            return CondensationStepOutput::default();
        }

        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        self.spontaneous_drip_cooldown = (self.spontaneous_drip_cooldown - dt).max(0.0);

        let density = cfg.density.clamp(0.0, 1.0);
        self.ensure_target_cache(cfg.zone, density);

        let rain_boost = if has_rain { 1.85 } else { 1.0 };
        let buildup_k = cfg.buildup_rate.clamp(0.05, 2.0) * 0.32 * rain_boost;
        let refog_k = cfg.refog_rate.clamp(0.0, 1.0) * 0.24 * rain_boost;
        let moisture_decay = (-dt * 0.16).exp();
        let evap_k = 0.45;

        let mut max_delta: f32 = 0.0;
        let mut any_nonzero = false;

        if dt > 0.0 {
            for idx in 0..self.fog.len() {
                let target = self.target_cache[idx];
                let old_fog = self.fog[idx];
                let old_m = self.moisture[idx];
                let wipe_mem = self.wipe_memory[idx];

                // Settle pushed-aside moisture smoothly back to 0.
                let mut new_m = old_m * moisture_decay;
                if new_m < 0.002 {
                    new_m = 0.0;
                }
                let dm = (new_m - old_m).abs();
                if dm > max_delta {
                    max_delta = dm;
                }
                self.moisture[idx] = new_m;

                // Approach target condensation density.
                let diff = target - old_fog;
                let mut new_fog = old_fog;
                if diff > 1e-5 {
                    let rate = if wipe_mem > 0.01 {
                        // Wiped areas refog at `cfg.refog_rate`, delayed gently where moisture is fresh.
                        let moisture_delay = 1.0 / (1.0 + new_m * 3.5);
                        refog_k * moisture_delay
                    } else {
                        buildup_k
                    };
                    if rate > 0.0 {
                        let step_mag = (diff * rate + rate * 0.06) * dt;
                        new_fog = old_fog + step_mag.min(diff);
                        if (target - new_fog).abs() < 5e-4 {
                            new_fog = target;
                        }
                    }
                    if wipe_mem > 0.0 {
                        // Release wipe memory once refog has progressed back near target.
                        if (target - new_fog).abs() < 0.02 || refog_k > 0.0 && new_fog >= target {
                            self.wipe_memory[idx] = 0.0;
                        } else if refog_k > 0.0 {
                            self.wipe_memory[idx] = (wipe_mem - dt * refog_k * 0.45).max(0.0);
                        }
                    }
                } else if diff < -1e-5 {
                    let step_mag = ((-diff) * evap_k + 0.04) * dt;
                    new_fog = old_fog - step_mag.min(-diff);
                    if (new_fog - target).abs() < 5e-4 {
                        new_fog = target;
                    }
                } else if old_fog != target {
                    new_fog = target;
                }

                let df = (new_fog - old_fog).abs();
                if df > max_delta {
                    max_delta = df;
                }
                self.fog[idx] = new_fog;

                if new_fog > 0.0 || new_m > 0.0 {
                    any_nonzero = true;
                }
            }
        } else {
            any_nonzero = self.has_any_content;
        }

        // Apply cursor finger-wiping.
        let mut wiped = false;
        if let Some(c) = cursor {
            if c.pos_logical.is_finite() && c.vel_logical.is_finite() {
                wiped = self.apply_cursor_wipe(c, cfg.wipe_radius_px.clamp(12.0, 90.0));
                self.prev_cursor = Some(c.pos_logical);
            } else {
                self.prev_cursor = None;
            }
        } else {
            self.prev_cursor = None;
        }

        // Spawn condensation drips from pooled moisture or very dense fog.
        let mut drip_discharged = false;
        if cfg.drips_enabled {
            drip_discharged = self.spawn_condensation_drips(dt, cfg.zone, has_rain, windows, monitor);
        }

        if wiped || drip_discharged {
            any_nonzero = true;
        }
        self.has_any_content = any_nonzero;

        let active_buildup = max_delta >= IDLE_DELTA_EPS;
        if active_buildup || wiped || drip_discharged {
            self.pack_bytes();
            self.dirty = true;
        }

        CondensationStepOutput {
            wiped,
            active_buildup,
        }
    }

    /// Carves narrow clear tracks along sliding raindrop segments, raising moisture on the sides.
    pub fn carve_drop_trails(&mut self, trails: &[CondensationWipeTrail]) {
        if !self.ready || trails.is_empty() {
            return;
        }

        let mut carved_any = false;
        for trail in trails {
            if !trail.prev_pos_logical.is_finite() || !trail.cur_pos_logical.is_finite() {
                continue;
            }
            let track_r = (trail.radius_logical.max(1.5) * 1.15).clamp(2.0, 48.0);
            let outer_r = track_r * 1.95;
            let track_r_sq = track_r * track_r;
            let outer_r_sq = outer_r * outer_r;

            let a = trail.prev_pos_logical;
            let b = trail.cur_pos_logical;
            let min_x = a.x.min(b.x) - outer_r;
            let max_x = a.x.max(b.x) + outer_r;
            let min_y = a.y.min(b.y) - outer_r;
            let max_y = a.y.max(b.y) + outer_r;

            let gx0 = ((min_x / self.cell_w).floor() as i32).clamp(0, self.grid_w as i32 - 1);
            let gx1 = ((max_x / self.cell_w).ceil() as i32).clamp(0, self.grid_w as i32 - 1);
            let gy0 = ((min_y / self.cell_h).floor() as i32).clamp(0, self.grid_h as i32 - 1);
            let gy1 = ((max_y / self.cell_h).ceil() as i32).clamp(0, self.grid_h as i32 - 1);

            if gx0 > gx1 || gy0 > gy1 {
                continue;
            }

            // Pass 1: carve clear track inside `track_r` and collect displaced fog volume.
            let mut displaced_sum = 0.0f32;
            let mut cleared_cells = 0u32;
            for gy in gy0..=gy1 {
                let wy = (gy as f32 + 0.5) * self.cell_h;
                let row = gy as usize * self.grid_w;
                for gx in gx0..=gx1 {
                    let wx = (gx as f32 + 0.5) * self.cell_w;
                    let d_sq = point_segment_dist_sq(wx, wy, a.x, a.y, b.x, b.y);
                    if d_sq >= track_r_sq {
                        continue;
                    }
                    let dist = d_sq.sqrt();
                    let q = 1.0 - dist / track_r;
                    let clear_frac = smoothstep(0.0, 0.35, q);
                    let idx = row + gx as usize;
                    let removed = self.fog[idx] * clear_frac;
                    if removed > 1e-4 {
                        self.fog[idx] = (self.fog[idx] - removed).max(0.0);
                        self.wipe_memory[idx] = self.wipe_memory[idx].max(0.9);
                        displaced_sum += removed;
                        cleared_cells += 1;
                        carved_any = true;
                    }
                    // Clear moisture inside the center of the drop track.
                    if q > 0.35 && self.moisture[idx] > 0.0 {
                        self.moisture[idx] *= 1.0 - (q - 0.35) * 0.9;
                        carved_any = true;
                    }
                }
            }

            // Pass 2: deposit a subtle moisture ridge along the sides of the carved trail.
            if cleared_cells > 0 && displaced_sum > 1e-4 {
                let avg_cleared = (displaced_sum / cleared_cells as f32).clamp(0.0, 1.0);
                let rim_inner = track_r * 0.85;
                let rim_mid = track_r * 1.30;
                let rim_half_w = (outer_r - rim_inner).max(1.0) * 0.5;
                for gy in gy0..=gy1 {
                    let wy = (gy as f32 + 0.5) * self.cell_h;
                    let row = gy as usize * self.grid_w;
                    for gx in gx0..=gx1 {
                        let wx = (gx as f32 + 0.5) * self.cell_w;
                        let d_sq = point_segment_dist_sq(wx, wy, a.x, a.y, b.x, b.y);
                        if d_sq < rim_inner * rim_inner || d_sq > outer_r_sq {
                            continue;
                        }
                        let dist = d_sq.sqrt();
                        let t = (dist - rim_mid) / rim_half_w;
                        let side_w = (-t * t * 2.4).exp();
                        let deposit = avg_cleared * 0.38 * side_w;
                        if deposit > 1e-4 {
                            let idx = row + gx as usize;
                            self.moisture[idx] = (self.moisture[idx] + deposit).min(1.0);
                            carved_any = true;
                        }
                    }
                }
            }
        }

        if carved_any {
            self.pack_bytes();
            self.dirty = true;
        }
    }

    /// Drains condensation drips spawned since the previous call.
    pub fn take_spawned_drops(&mut self) -> Vec<CondensationDrip> {
        std::mem::take(&mut self.spawned_drops)
    }

    /// Samples current fog density (`0..=1`) at a logical monitor-local position.
    pub fn sample_fog(&self, pos_logical: Vec2) -> f32 {
        self.sample_field(&self.fog, pos_logical)
    }

    /// Samples current pushed-aside moisture (`0..=1`) at a logical monitor-local position.
    pub fn sample_moisture(&self, pos_logical: Vec2) -> f32 {
        self.sample_field(&self.moisture, pos_logical)
    }

    fn sample_field(&self, field: &[f32], pos_logical: Vec2) -> f32 {
        if !self.ready || field.is_empty() {
            return 0.0;
        }
        let gx = ((pos_logical.x / self.cell_w).floor() as i32).clamp(0, self.grid_w as i32 - 1);
        let gy = ((pos_logical.y / self.cell_h).floor() as i32).clamp(0, self.grid_h as i32 - 1);
        field[gy as usize * self.grid_w + gx as usize]
    }

    fn ensure_target_cache(&mut self, zone: CondensationZone, density: f32) {
        if self.cached_zone == Some(zone) && (self.cached_density - density).abs() < 1e-4 {
            return;
        }
        self.cached_zone = Some(zone);
        self.cached_density = density;

        if density <= 1e-4 {
            self.target_cache.fill(0.0);
            return;
        }

        let seed_x = self.monitor_seed * 3.71;
        let seed_y = self.monitor_seed * 7.19;
        let inv_w = 1.0 / self.grid_w.max(1) as f32;
        let inv_h = 1.0 / self.grid_h.max(1) as f32;

        for gy in 0..self.grid_h {
            let v = (gy as f32 + 0.5) * inv_h;
            let dy = (v - 0.5).abs() * 2.0;
            let row = gy * self.grid_w;
            for gx in 0..self.grid_w {
                let u = (gx as f32 + 0.5) * inv_w;
                let dx = (u - 0.5).abs() * 2.0;

                let n0 = value_noise_2d(u * 4.5 + seed_x, v * 3.2 + seed_y);
                let n1 = value_noise_2d(u * 9.5 + seed_y, v * 7.0 + seed_x);
                let noise = n0 * 0.65 + n1 * 0.35;

                let edge_d = dx.max(dy);
                let target = match zone {
                    CondensationZone::Edges => {
                        let corner_d = (dx * dx + dy * dy).sqrt() * 0.72;
                        let reach = 0.55 * edge_d + 0.45 * corner_d;
                        let vig = smoothstep(0.40, 0.94, reach + (noise - 0.5) * 0.22);
                        (vig * density).clamp(0.0, 1.0)
                    }
                    CondensationZone::Windows
                    | CondensationZone::WallpaperOnly
                    | CondensationZone::Fullscreen => {
                        let mod_val = 0.80 + 0.20 * noise + 0.06 * edge_d * edge_d;
                        (density * mod_val).clamp(0.0, 1.0)
                    }
                };
                self.target_cache[row + gx] = target;
            }
        }
    }

    fn apply_cursor_wipe(&mut self, cursor: CondensationCursor, radius: f32) -> bool {
        let speed = cursor.vel_logical.length();
        let strength = if cursor.left_down {
            1.0
        } else if speed > HOVER_WIPE_SPEED_THRESHOLD {
            let t = smoothstep(HOVER_WIPE_SPEED_THRESHOLD, HOVER_WIPE_SPEED_FULL, speed);
            0.35 + 0.65 * t
        } else {
            return false;
        };

        let start = match self.prev_cursor {
            Some(prev) if (cursor.pos_logical - prev).length() <= MAX_CURSOR_JUMP_LOGICAL => prev,
            _ => cursor.pos_logical,
        };
        let seg = cursor.pos_logical - start;
        let dist = seg.length();
        let step_len = (radius * 0.35).max(4.0);
        let samples = ((dist / step_len).ceil() as usize + 1).clamp(1, MAX_WIPE_SUBSTEPS);

        let mut any_wiped = false;
        for s in 0..samples {
            let t = if samples == 1 {
                1.0
            } else {
                s as f32 / (samples - 1) as f32
            };
            let center = start.lerp(cursor.pos_logical, t);
            if self.stamp_wipe_circle(center, radius, strength) {
                any_wiped = true;
            }
        }
        any_wiped
    }

    fn stamp_wipe_circle(&mut self, center: Vec2, radius: f32, strength: f32) -> bool {
        let rim_outer = radius * 1.44;
        let gx0 = (((center.x - rim_outer) / self.cell_w).floor() as i32)
            .clamp(0, self.grid_w as i32 - 1);
        let gx1 =
            (((center.x + rim_outer) / self.cell_w).ceil() as i32).clamp(0, self.grid_w as i32 - 1);
        let gy0 = (((center.y - rim_outer) / self.cell_h).floor() as i32)
            .clamp(0, self.grid_h as i32 - 1);
        let gy1 =
            (((center.y + rim_outer) / self.cell_h).ceil() as i32).clamp(0, self.grid_h as i32 - 1);

        if gx0 > gx1 || gy0 > gy1 {
            return false;
        }

        let r_sq = radius * radius;
        let rim_outer_sq = rim_outer * rim_outer;
        let rim_inner = radius * 0.72;
        let rim_inner_sq = rim_inner * rim_inner;

        // Pass 1: clear fog inside `radius` and push existing interior moisture outward.
        let mut displaced_sum = 0.0f32;
        let mut cleared_cells = 0u32;
        let mut touched = false;

        for gy in gy0..=gy1 {
            let wy = (gy as f32 + 0.5) * self.cell_h;
            let dy = wy - center.y;
            let row = gy as usize * self.grid_w;
            for gx in gx0..=gx1 {
                let wx = (gx as f32 + 0.5) * self.cell_w;
                let dx = wx - center.x;
                let d_sq = dx * dx + dy * dy;
                if d_sq >= r_sq {
                    continue;
                }
                let dist = d_sq.sqrt();
                let inner_q = 1.0 - dist / radius;
                let clear_frac = strength * smoothstep(0.0, 0.30, inner_q);
                let idx = row + gx as usize;

                let old_fog = self.fog[idx];
                let removed = old_fog * clear_frac;
                if removed > 1e-4 {
                    self.fog[idx] = (old_fog - removed).max(0.0);
                    displaced_sum += removed;
                    cleared_cells += 1;
                    touched = true;
                }
                if clear_frac > 0.25 {
                    self.wipe_memory[idx] = 1.0;
                }
                // Clear existing moisture from the clean core and transfer it to displaced volume.
                if inner_q > 0.35 && self.moisture[idx] > 1e-4 {
                    let pushed = self.moisture[idx] * (strength * smoothstep(0.35, 0.70, inner_q));
                    self.moisture[idx] = (self.moisture[idx] - pushed).max(0.0);
                    displaced_sum += pushed * 0.75;
                    cleared_cells += 1;
                    touched = true;
                }
            }
        }

        // Pass 2: deposit displaced moisture as a wet rim around the stroke, biased downward (+Y).
        if cleared_cells > 0 && displaced_sum > 1e-4 {
            let avg_displaced = (displaced_sum / cleared_cells as f32).clamp(0.0, 1.0);
            for gy in gy0..=gy1 {
                let wy = (gy as f32 + 0.5) * self.cell_h;
                let dy = wy - center.y;
                let row = gy as usize * self.grid_w;
                for gx in gx0..=gx1 {
                    let wx = (gx as f32 + 0.5) * self.cell_w;
                    let dx = wx - center.x;
                    let d_sq = dx * dx + dy * dy;
                    if d_sq < rim_inner_sq || d_sq > rim_outer_sq {
                        continue;
                    }
                    let dist = d_sq.sqrt().max(1e-3);
                    let norm_r = dist / radius;
                    let ring_t = (norm_r - 1.05) / 0.32;
                    let ring_w = (-ring_t * ring_t * 2.2).exp()
                        * smoothstep(0.70, 0.90, norm_r)
                        * (1.0 - smoothstep(1.22, 1.44, norm_r));
                    // Bias moisture accumulation toward the bottom edge (+Y) of the wipe stroke.
                    let dy_norm = (dy / dist).clamp(-1.0, 1.0);
                    let bottom_bias = 0.78 + 0.44 * dy_norm.clamp(-0.6, 1.0);
                    let deposit = avg_displaced * (0.72 + 0.28 * strength) * ring_w * bottom_bias;
                    if deposit > 1e-4 {
                        let idx = row + gx as usize;
                        self.moisture[idx] = (self.moisture[idx] + deposit).min(1.0);
                        touched = true;
                    }
                }
            }
        }

        touched
    }

    fn spawn_condensation_drips(
        &mut self,
        dt: f32,
        zone: CondensationZone,
        has_rain: bool,
        windows: &[WindowRect],
        monitor: &MonitorInfo,
    ) -> bool {
        if self.spawned_drops.len() >= MAX_QUEUED_DROPS {
            return false;
        }

        let mut discharged = false;

        // 1. Pooled moisture drips (up to 3 distinct peaks per step where moisture > 0.78).
        for _ in 0..3 {
            if self.spawned_drops.len() >= MAX_QUEUED_DROPS {
                break;
            }
            let mut best_idx: Option<usize> = None;
            let mut best_m: f32 = MOISTURE_DRIP_THRESHOLD;
            for (idx, &m) in self.moisture.iter().enumerate() {
                if m > best_m {
                    best_m = m;
                    best_idx = Some(idx);
                }
            }
            let Some(idx) = best_idx else {
                break;
            };
            let gx = idx % self.grid_w;
            let gy = idx / self.grid_w;
            let pos = Vec2::new(
                (gx as f32 + 0.5) * self.cell_w,
                (gy as f32 + 0.5) * self.cell_h,
            );
            let win_id = topmost_window_at(pos, windows, monitor);
            // Always discharge local moisture so invalid-zone cells don't stall the peak search.
            self.discharge_drip_neighborhood(gx, gy, true);
            discharged = true;

            if zone_allows_drip(zone, win_id) {
                let radius = (2.8 + (best_m - MOISTURE_DRIP_THRESHOLD) * 10.0).clamp(2.8, 5.2);
                self.spawned_drops.push(CondensationDrip {
                    pos_logical: pos,
                    radius,
                    window_id: win_id,
                });
            }
        }

        // 2. Probabilistic spontaneous drips from very dense fog (`fog > 0.85`) with cooldown.
        if self.spontaneous_drip_cooldown <= 0.0
            && dt > 0.0
            && self.spawned_drops.len() < MAX_QUEUED_DROPS
        {
            let trigger_prob = (dt * if has_rain { 0.90 } else { 0.45 }).clamp(0.0, 0.5);
            if self.next_rand_f32() < trigger_prob {
                let total = self.fog.len();
                // Sample up to 16 random candidate cells for O(1) cost.
                for _ in 0..16 {
                    let idx = (self.next_rand_u32() as usize) % total.max(1);
                    let f = self.fog[idx];
                    if f > FOG_DRIP_THRESHOLD {
                        let gx = idx % self.grid_w;
                        let gy = idx / self.grid_w;
                        let pos = Vec2::new(
                            (gx as f32 + 0.5) * self.cell_w,
                            (gy as f32 + 0.5) * self.cell_h,
                        );
                        let win_id = topmost_window_at(pos, windows, monitor);
                        if !zone_allows_drip(zone, win_id) {
                            continue;
                        }
                        self.discharge_drip_neighborhood(gx, gy, false);
                        let radius = (2.4 + (f - FOG_DRIP_THRESHOLD) * 11.0).clamp(2.4, 4.4);
                        self.spawned_drops.push(CondensationDrip {
                            pos_logical: pos,
                            radius,
                            window_id: win_id,
                        });
                        self.spontaneous_drip_cooldown = if has_rain { 0.45 } else { 0.85 };
                        discharged = true;
                        break;
                    }
                }
            }
        }

        discharged
    }

    fn discharge_drip_neighborhood(&mut self, cx: usize, cy: usize, from_moisture: bool) {
        let radius_cells: i32 = 2;
        let x0 = (cx as i32 - radius_cells).max(0) as usize;
        let x1 = (cx as i32 + radius_cells).min(self.grid_w as i32 - 1) as usize;
        let y0 = (cy as i32 - radius_cells).max(0) as usize;
        let y1 = (cy as i32 + radius_cells).min(self.grid_h as i32 - 1) as usize;

        for gy in y0..=y1 {
            let row = gy * self.grid_w;
            let dy = gy as i32 - cy as i32;
            for gx in x0..=x1 {
                let dx = gx as i32 - cx as i32;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq > radius_cells * radius_cells + 1 {
                    continue;
                }
                let idx = row + gx;
                let fall = 1.0 - (dist_sq as f32).sqrt() / (radius_cells as f32 + 1.0);
                if from_moisture {
                    self.moisture[idx] *= 1.0 - 0.78 * fall;
                    self.fog[idx] *= 1.0 - 0.22 * fall;
                } else {
                    self.fog[idx] *= 1.0 - 0.30 * fall;
                    self.moisture[idx] *= 1.0 - 0.40 * fall;
                    self.wipe_memory[idx] = self.wipe_memory[idx].max(0.5 * fall);
                }
            }
        }
    }

    fn pack_bytes(&mut self) {
        for (i, (&f, &m)) in self.fog.iter().zip(&self.moisture).enumerate() {
            self.bytes[i * 2] = (f.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.bytes[i * 2 + 1] = (m.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    fn next_rand_u32(&mut self) -> u32 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(747_796_405)
            .wrapping_add(2_891_336_453);
        let word = ((self.rng_state >> ((self.rng_state >> 28) + 4)) ^ self.rng_state)
            .wrapping_mul(277_803_737);
        (word >> 22) ^ word
    }

    fn next_rand_f32(&mut self) -> f32 {
        (self.next_rand_u32() & 0x00FF_FFFF) as f32 / 16_777_216.0
    }
}

/// Returns the ID of the topmost visible non-panel window covering `pos_logical` on `monitor`.
pub fn topmost_window_at(
    pos_logical: Vec2,
    windows: &[WindowRect],
    monitor: &MonitorInfo,
) -> Option<u64> {
    let mut best: Option<(u32, u64)> = None;
    for w in windows {
        if w.width == 0
            || w.height == 0
            || w.is_minimized
            || w.is_on_other_desktop
            || w.is_desktop_or_panel
            || is_own_overlay_class(&w.app_class)
        {
            continue;
        }
        let lx = (w.x - monitor.x) as f32;
        let ly = (w.y - monitor.y) as f32;
        let lw = w.width as f32;
        let lh = w.height as f32;
        if pos_logical.x >= lx
            && pos_logical.x < lx + lw
            && pos_logical.y >= ly
            && pos_logical.y < ly + lh
        {
            match best {
                Some((z, _)) if z >= w.z_order => {}
                _ => best = Some((w.z_order, w.id)),
            }
        }
    }
    best.map(|(_, id)| id)
}

fn zone_allows_drip(zone: CondensationZone, window_id: Option<u64>) -> bool {
    match zone {
        CondensationZone::Windows => window_id.is_some(),
        CondensationZone::WallpaperOnly => window_id.is_none(),
        CondensationZone::Edges | CondensationZone::Fullscreen => true,
    }
}

fn seed_for_monitor(monitor: &MonitorInfo) -> u32 {
    let lo = monitor.id as u32;
    let hi = (monitor.id >> 32) as u32;
    (lo ^ hi.wrapping_mul(0x9E37_79B9)).wrapping_mul(0x85EB_CA6B) | 1
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = (edge1 - edge0).max(1e-6);
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash21_cpu(ix: i32, iy: i32) -> f32 {
    let mut h = (ix as u32).wrapping_mul(374_761_393) ^ (iy as u32).wrapping_mul(668_265_263);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00FF_FFFF) as f32 / 16_777_216.0
}

fn value_noise_2d(x: f32, y: f32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash21_cpu(ix, iy);
    let b = hash21_cpu(ix + 1, iy);
    let c = hash21_cpu(ix, iy + 1);
    let d = hash21_cpu(ix + 1, iy + 1);
    let ab = a + (b - a) * sx;
    let cd = c + (d - c) * sx;
    ab + (cd - ab) * sy
}

fn point_segment_dist_sq(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let t = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    let dx = pax - bax * t;
    let dy = pay - bay * t;
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::garland::GpuBulbInstance;
    use crate::ledge::GpuWindowRect;

    fn test_monitor() -> MonitorInfo {
        MonitorInfo {
            id: 42,
            name: "DP-1".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    fn enabled_fullscreen_cfg() -> CondensationConfig {
        CondensationConfig {
            enabled: true,
            zone: CondensationZone::Fullscreen,
            density: 0.75,
            buildup_rate: 1.2,
            refog_rate: 0.25,
            wipe_radius_px: 36.0,
            drips_enabled: true,
        }
    }

    #[test]
    fn grid_respects_resolution_cap_and_rg8_size() {
        let mon_4k = MonitorInfo {
            id: 9,
            name: "4K".into(),
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        };
        let mut sim = CondensationSim::new();
        sim.ensure_size(&mon_4k);
        assert!(sim.is_ready());
        let (w, h) = sim.grid_size();
        assert!(w <= MAX_GRID_W as u32);
        assert!(h <= MAX_GRID_H as u32);
        assert_eq!(sim.bytes().len(), (w * h * 2) as usize);
        assert!(sim.bytes().len() <= MAX_GRID_W * MAX_GRID_H * 2);
    }

    #[test]
    fn cursor_wiping_clears_fog_and_raises_rim_moisture() {
        let mon = test_monitor();
        let cfg = enabled_fullscreen_cfg();
        let mut sim = CondensationSim::new();

        // Build up condensation across the screen.
        for _ in 0..80 {
            sim.step(0.1, &cfg, true, None, &[], &mon);
        }
        let center = Vec2::new(600.0, 400.0);
        let fog_before = sim.sample_fog(center);
        assert!(
            fog_before > 0.55,
            "expected substantial fog buildup, got {fog_before}"
        );

        // Slow hover (< 55 px/s) without left_down must NOT wipe.
        let slow_hover = CondensationCursor {
            pos_logical: center,
            vel_logical: Vec2::new(30.0, 0.0),
            left_down: false,
        };
        let out_slow = sim.step(1.0 / 60.0, &cfg, false, Some(slow_hover), &[], &mon);
        assert!(!out_slow.wiped, "slow hover should not wipe");
        assert!(sim.sample_fog(center) > 0.50);

        // Dragging with left_down wipes cleanly and deposits moisture along the rim (especially bottom).
        let drag_start = CondensationCursor {
            pos_logical: Vec2::new(520.0, 400.0),
            vel_logical: Vec2::new(240.0, 0.0),
            left_down: true,
        };
        let drag_end = CondensationCursor {
            pos_logical: Vec2::new(680.0, 400.0),
            vel_logical: Vec2::new(240.0, 0.0),
            left_down: true,
        };
        let out1 = sim.step(1.0 / 60.0, &cfg, false, Some(drag_start), &[], &mon);
        let out2 = sim.step(1.0 / 60.0, &cfg, false, Some(drag_end), &[], &mon);
        assert!(out1.wiped && out2.wiped);

        let fog_after = sim.sample_fog(center);
        assert!(
            fog_after < 0.05,
            "fog at wipe center should be cleared near 0, got {fog_after}"
        );

        let rim_bottom = Vec2::new(600.0, 400.0 + cfg.wipe_radius_px * 1.05);
        let rim_top = Vec2::new(600.0, 400.0 - cfg.wipe_radius_px * 1.05);
        let m_bottom = sim.sample_moisture(rim_bottom);
        let m_top = sim.sample_moisture(rim_top);
        assert!(
            m_bottom > 0.15,
            "expected wet rim moisture at bottom edge of stroke, got {m_bottom}"
        );
        assert!(
            m_bottom > m_top,
            "bottom rim moisture ({m_bottom}) should exceed top rim ({m_top})"
        );
    }

    #[test]
    fn carve_drop_trails_clears_track_and_raises_side_moisture() {
        let mon = test_monitor();
        let cfg = enabled_fullscreen_cfg();
        let mut sim = CondensationSim::new();

        for _ in 0..80 {
            sim.step(0.1, &cfg, true, None, &[], &mon);
        }
        let _ = sim.take_dirty();

        let trail = CondensationWipeTrail {
            prev_pos_logical: Vec2::new(900.0, 200.0),
            cur_pos_logical: Vec2::new(900.0, 320.0),
            radius_logical: 10.0,
            window_id: None,
        };
        let fog_before = sim.sample_fog(Vec2::new(900.0, 260.0));
        assert!(fog_before > 0.55);

        sim.carve_drop_trails(&[trail]);
        assert!(sim.dirty(), "carving a trail must mark the texture dirty");

        let fog_track = sim.sample_fog(Vec2::new(900.0, 260.0));
        let fog_far = sim.sample_fog(Vec2::new(960.0, 260.0));
        assert!(
            fog_track < 0.10,
            "drop trail center should be carved clear, got {fog_track}"
        );
        assert!(
            fog_far > 0.50,
            "fog away from the trail should stay intact, got {fog_far}"
        );

        let side_m = sim.sample_moisture(Vec2::new(900.0 + 15.0, 260.0));
        assert!(
            side_m > 0.05,
            "moisture should rise along the sides of the drop trail, got {side_m}"
        );
    }

    #[test]
    fn drips_enabled_spawns_drops_when_moisture_is_high() {
        let mon = test_monitor();
        let cfg = CondensationConfig {
            enabled: true,
            zone: CondensationZone::Windows,
            density: 0.70,
            buildup_rate: 1.0,
            refog_rate: 0.15,
            wipe_radius_px: 34.0,
            drips_enabled: true,
        };
        let win = WindowRect {
            id: 777,
            x: 200,
            y: 100,
            width: 800,
            height: 600,
            z_order: 5,
            ..Default::default()
        };

        let mut sim = CondensationSim::new();
        sim.ensure_size(&mon);

        // Inject high pooled moisture inside the window region.
        let gx = (500.0 / sim.cell_w) as usize;
        let gy = (350.0 / sim.cell_h) as usize;
        let idx = gy * sim.grid_w + gx;
        sim.moisture[idx] = 0.92;
        sim.has_any_content = true;

        sim.step(1.0 / 60.0, &cfg, false, None, std::slice::from_ref(&win), &mon);
        let drops = sim.take_spawned_drops();
        assert!(
            !drops.is_empty(),
            "expected high moisture (> 0.78) to spawn at least one CondensationDrip"
        );
        assert_eq!(drops[0].window_id, Some(777));
        assert!(drops[0].radius >= 2.5);
        assert!(
            sim.moisture[idx] < 0.50,
            "spawning a drip should discharge local moisture, got {}",
            sim.moisture[idx]
        );
        assert!(
            sim.take_spawned_drops().is_empty(),
            "take_spawned_drops must drain the queue"
        );
    }

    #[test]
    fn dirty_becomes_false_after_stabilizing() {
        let mon = test_monitor();
        let cfg = CondensationConfig {
            enabled: true,
            zone: CondensationZone::Edges,
            density: 0.65,
            buildup_rate: 1.5,
            refog_rate: 0.3,
            wipe_radius_px: 34.0,
            drips_enabled: true,
        };
        let mut sim = CondensationSim::new();

        // Advance until equilibrium.
        for _ in 0..300 {
            sim.step(0.1, &cfg, false, None, &[], &mon);
        }
        // Drain any dirty flag from the buildup phase.
        let _ = sim.take_dirty();

        // Next idle frame must NOT mark dirty or claim active_buildup.
        let out = sim.step(1.0 / 60.0, &cfg, false, None, &[], &mon);
        assert!(
            !out.active_buildup,
            "stabilized simulation should report active_buildup = false"
        );
        assert!(
            !sim.dirty(),
            "stabilized simulation should keep dirty = false (zero GPU uploads)"
        );

        // Edges mode must keep the center clear for readability.
        assert!(
            sim.sample_fog(Vec2::new(960.0, 540.0)) < 0.05,
            "Edges zone must keep screen center readable"
        );
        assert!(
            sim.sample_fog(Vec2::new(24.0, 24.0)) > 0.45,
            "Edges zone must accumulate fog at screen corners"
        );

        // Clear resets fields and sets dirty = true.
        sim.clear();
        assert!(sim.dirty());
        assert_eq!(sim.sample_fog(Vec2::new(24.0, 24.0)), 0.0);
    }

    #[test]
    fn uniforms_layout_and_wgsl_validate_cleanly() {
        assert_eq!(std::mem::size_of::<CondensationUniforms>(), 64);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, screen_size), 0);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, dpi), 8);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, time), 12);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, density), 16);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, blur_strength), 20);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, zone_mode), 24);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, has_backdrop), 28);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, premultiplied), 32);
        assert_eq!(
            std::mem::offset_of!(CondensationUniforms, time_of_day_tint),
            36
        );
        assert_eq!(
            std::mem::offset_of!(CondensationUniforms, time_of_day_hour),
            40
        );
        assert_eq!(std::mem::offset_of!(CondensationUniforms, monitor_seed), 44);
        assert_eq!(std::mem::offset_of!(CondensationUniforms, window_count), 48);
        assert_eq!(
            std::mem::offset_of!(CondensationUniforms, garland_enabled),
            52
        );
        assert_eq!(std::mem::offset_of!(CondensationUniforms, bulb_count), 56);
        assert_eq!(
            std::mem::offset_of!(CondensationUniforms, backdrop_is_live),
            60
        );

        let module = naga::front::wgsl::parse_str(CONDENSATION_WGSL).unwrap_or_else(|e| {
            panic!(
                "WGSL parse failed for condensation.wgsl:\n{}",
                e.emit_to_string(CONDENSATION_WGSL)
            )
        });

        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("WGSL validation failed for condensation.wgsl: {e:?}"));

        // Verify WGSL CondensationUniforms member offsets match Rust exactly.
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("CondensationUniforms"))
            .expect("CondensationUniforms struct must exist in condensation.wgsl");
        let naga::TypeInner::Struct { members, span } = &ty.inner else {
            panic!("expected struct CondensationUniforms");
        };
        assert_eq!(*span as usize, std::mem::size_of::<CondensationUniforms>());

        let expected_offsets = [
            ("screen_size", std::mem::offset_of!(CondensationUniforms, screen_size)),
            ("dpi", std::mem::offset_of!(CondensationUniforms, dpi)),
            ("time", std::mem::offset_of!(CondensationUniforms, time)),
            ("density", std::mem::offset_of!(CondensationUniforms, density)),
            ("blur_strength", std::mem::offset_of!(CondensationUniforms, blur_strength)),
            ("zone_mode", std::mem::offset_of!(CondensationUniforms, zone_mode)),
            ("has_backdrop", std::mem::offset_of!(CondensationUniforms, has_backdrop)),
            ("premultiplied", std::mem::offset_of!(CondensationUniforms, premultiplied)),
            (
                "time_of_day_tint",
                std::mem::offset_of!(CondensationUniforms, time_of_day_tint),
            ),
            (
                "time_of_day_hour",
                std::mem::offset_of!(CondensationUniforms, time_of_day_hour),
            ),
            ("monitor_seed", std::mem::offset_of!(CondensationUniforms, monitor_seed)),
            ("window_count", std::mem::offset_of!(CondensationUniforms, window_count)),
            (
                "garland_enabled",
                std::mem::offset_of!(CondensationUniforms, garland_enabled),
            ),
            ("bulb_count", std::mem::offset_of!(CondensationUniforms, bulb_count)),
            (
                "backdrop_is_live",
                std::mem::offset_of!(CondensationUniforms, backdrop_is_live),
            ),
        ];
        for (name, offset) in expected_offsets {
            let member = members
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing WGSL member CondensationUniforms.{name}"));
            assert_eq!(
                member.offset as usize, offset,
                "offset mismatch for CondensationUniforms.{name}"
            );
        }

        // Verify storage buffer struct sizes match ledge::GpuWindowRect and garland::GpuBulbInstance.
        for (wgsl_name, rust_size) in [
            ("GpuWindowRect", std::mem::size_of::<GpuWindowRect>()),
            ("BulbInstance", std::mem::size_of::<GpuBulbInstance>()),
        ] {
            let (_, sty) = module
                .types
                .iter()
                .find(|(_, ty)| ty.name.as_deref() == Some(wgsl_name))
                .unwrap_or_else(|| panic!("{wgsl_name} struct must exist in condensation.wgsl"));
            let naga::TypeInner::Struct { span, .. } = &sty.inner else {
                panic!("expected struct {wgsl_name}");
            };
            assert_eq!(*span as usize, rust_size, "{wgsl_name} size mismatch");
        }
    }
}
