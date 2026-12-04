//! Window snow-ledge physics (`SnowLayer` model) for `de-scene-snow`.
//!
//! Tracks smooth damped window motion, move vs. resize vs. jump separation,
//! rigid-body drift inertia (`offset`, `GRIP`/`SLIP`, `ADHESION`/`BREAK_LIFT`),
//! oscillatory shake (`agitation`), rounded window corners, screen-edge scraping,
//! parking grace periods, and dormant workspace/minimized caching.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use de_core::policy::is_own_overlay_class;
use de_core::types::{MonitorInfo, WindowRect};
use glam::Vec2;

pub const MAX_LEDGE_SLOTS: usize = 256;
pub const MAX_WINDOW_SLOTS: usize = 255;
pub const FLOOR_LEDGE_SLOT: usize = 255;
pub const MAX_LEDGE_COLS: usize = 1024;
pub const FLOOR_OWNER_ID: u32 = 0xFFFF_FFFF;

pub const LEDGE_FLAG_BREAK_LOOSE: u32 = 1 << 0;
pub const LEDGE_FLAG_CLOSE_BURST: u32 = 1 << 1;
pub const LEDGE_FLAG_TELEPORTED: u32 = 1 << 2;
pub const LEDGE_FLAG_CLEAR_SLOT: u32 = 1 << 3;
pub const LEDGE_FLAG_IS_FLOOR: u32 = 1 << 4;
pub const LEDGE_FLAG_SCRAPE_LEFT: u32 = 1 << 5;
pub const LEDGE_FLAG_SCRAPE_RIGHT: u32 = 1 << 6;
pub const LEDGE_FLAG_ACTIVE: u32 = 1 << 7;
pub const LEDGE_FLAG_IS_PANEL: u32 = 1 << 8;

const JUMP_SPEED_PX_S: f32 = 9000.0;
const JUMP_MIN_DIST_PX: f32 = 360.0;
const GRAVITY_PX_S2: f32 = 980.0;
const GRIP: f32 = 1.6;
const KINETIC_GRIP_RATIO: f32 = 0.72;
const SLIP_DAMPING: f32 = 5.0;
const ADHESION_PX_S2: f32 = 1400.0;
/// Cohesive lift threshold (logical px) matching `composite.wgsl`'s existing drift scan window
/// (zero extra fullscreen scan cost) before handing off cleanly into free-falling `SnowSlab`s.
pub const DETACH_SLAB_LIFT_PX: f32 = 8.0;
/// Short hold bridging a single 16..20 ms compositor tick on high-refresh displays without lag.
const POS_STALE_HOLD_SECS: f32 = 0.024;
const SHAKE_MIN_VEL_PX_S: f32 = 160.0;
const REVERSAL_WINDOW_SECS: f32 = 0.35;
const AGITATION_TAU_SECS: f32 = 0.35;
const PARKING_GRACE_SECS: f32 = 0.25;
const REGROWTH_SECS: f32 = 0.40;
const MAX_DORMANT_CACHE: usize = 200;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
pub struct GpuWindowRect {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
    pub owner_id: u32,
    pub flags: u32,
    pub slot_idx: u32,
    pub corner_radius_px: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GpuLedgeMeta {
    pub origin_x: f32,
    pub origin_y: f32,
    pub width_px: f32,
    pub col_width_px: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub vel_x: f32,
    pub vel_y: f32,
    pub col_count: u32,
    pub col_shift: i32,
    pub agitation: f32,
    pub regrowth_alpha: f32,
    pub corner_radius_px: f32,
    pub scrape_cols: u32,
    pub flags: u32,
    pub max_drift_px: f32,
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

#[derive(Debug, Clone)]
struct LedgeState {
    slot_idx: usize,
    /// Mask Z rank (1-based) of this window; travels with shed particles for occlusion.
    z_rank: u32,
    raw_pos: Vec2,
    raw_size: Vec2,
    last_distinct_pos: Vec2,
    pos_stale_secs: f32,
    smooth_vel: Vec2,
    smooth_acc: Vec2,
    offset: Vec2,
    offset_vel: Vec2,
    /// True while the intact snowcap has unstuck vertically and is free-falling under gravity.
    airborne: bool,
    /// World logical Y of the hovering snowcap base while `airborne == true`.
    cap_world_y: f32,
    /// World logical velocity of the hovering snowcap while `airborne == true`.
    cap_vel: Vec2,
    resize_drift_px: f32,
    swing_dir: Vec2,
    /// Counts down after a first velocity reversal; a second reversal within the window
    /// confirms oscillatory shaking rather than a single normal drag-and-stop.
    reversal_timer: f32,
    agitation: f32,
    shake_intensity: f32,
    regrowth_t: f32,
    is_panel: bool,
    is_fullscreen: bool,
    is_maximized: bool,
    corner_radius_logical: f32,
    needs_clear: bool,
}

#[derive(Debug, Clone)]
struct ParkedLedge {
    state: LedgeState,
    remaining_secs: f32,
}

#[derive(Debug, Clone)]
struct DormantLedge {
    state: LedgeState,
    last_used_seq: u64,
}

pub struct LedgeStepOutput {
    pub gpu_windows: Vec<GpuWindowRect>,
    pub ledge_metas: Vec<GpuLedgeMeta>,
    pub deltas: Vec<GpuWindowDelta>,
    pub mask_dirty: bool,
    pub any_interactive: bool,
    /// True when any window detached or shed cohesive snow slabs this frame.
    pub any_slabs_emitted: bool,
}

/// Maps a 64-bit platform window ID into a non-reserved 32-bit GPU owner ID (`1..=0xFFFFFFFE`).
pub fn window_owner_id(id: u64) -> u32 {
    let mut mixed = ((id >> 32) as u32) ^ (id as u32) ^ 0x9E37_79B9;
    if mixed == 0 || mixed == FLOOR_OWNER_ID {
        mixed = 1;
    }
    mixed
}

pub fn col_width_for_logical_width(width_logical: f32) -> (f32, u32) {
    let w = width_logical.max(2.0);
    let col_w = (w / MAX_LEDGE_COLS as f32).max(2.0);
    let cols = ((w / col_w).ceil() as u32).clamp(1, MAX_LEDGE_COLS as u32);
    (col_w, cols)
}

/// Critically damped spring tracker matching `Snowhush` (`TRACK_TIME = 0.06s`).
pub fn smooth_damp_vec2(
    current: Vec2,
    target: Vec2,
    velocity: &mut Vec2,
    smooth_time: f32,
    dt: f32,
) -> Vec2 {
    let st = smooth_time.max(0.0001);
    let omega = 2.0 / st;
    let x = omega * dt;
    let exp = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
    let change = current - target;
    let temp = (*velocity + omega * change) * dt;
    *velocity = (*velocity - omega * temp) * exp;
    target + (change + temp) * exp
}

pub struct LedgeTracker {
    active: HashMap<u32, LedgeState>,
    parked: HashMap<u32, ParkedLedge>,
    dormant: HashMap<u32, DormantLedge>,
    free_slots: Vec<usize>,
    seq: u64,
    floor_cleared: bool,
    /// Bottom-to-top owner IDs of the last stepped stack; any change re-rasterizes the mask.
    last_stack: Vec<u32>,
}

impl Default for LedgeTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl LedgeTracker {
    pub fn new() -> Self {
        let free_slots = (0..MAX_WINDOW_SLOTS).rev().collect();
        Self {
            active: HashMap::new(),
            parked: HashMap::new(),
            dormant: HashMap::new(),
            free_slots,
            seq: 1,
            floor_cleared: false,
            last_stack: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.active.clear();
        self.parked.clear();
        self.dormant.clear();
        self.free_slots = (0..MAX_WINDOW_SLOTS).rev().collect();
        self.last_stack.clear();
        self.floor_cleared = false;
    }

    fn alloc_slot(&mut self) -> Option<usize> {
        if let Some(slot) = self.free_slots.pop() {
            return Some(slot);
        }
        // Evict oldest dormant slot if all 255 slots are occupied.
        let oldest_id = self
            .dormant
            .iter()
            .min_by_key(|(_, d)| d.last_used_seq)
            .map(|(id, _)| *id);
        if let Some(id) = oldest_id
            && let Some(evicted) = self.dormant.remove(&id)
        {
            return Some(evicted.state.slot_idx);
        }
        None
    }

    fn trim_dormant_cache(&mut self) {
        while self.dormant.len() > MAX_DORMANT_CACHE {
            let oldest_id = self
                .dormant
                .iter()
                .min_by_key(|(_, d)| d.last_used_seq)
                .map(|(id, _)| *id);
            let Some(id) = oldest_id else {
                break;
            };
            if let Some(removed) = self.dormant.remove(&id) {
                self.free_slots.push(removed.state.slot_idx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        monitor_layout: &[MonitorInfo],
        windows: &[WindowRect],
        dt_secs: f32,
        shake_sensitivity: f32,
        rounded_corners: bool,
        corner_radius_cfg: f32,
        max_drift_px: f32,
        cell_px: f32,
    ) -> LedgeStepOutput {
        self.seq = self.seq.wrapping_add(1);
        let dt = dt_secs.clamp(0.001, 0.05);
        let scale = monitor.scale_factor.max(0.25);
        let mon_logical_w = monitor.logical_width().max(1.0);
        let mon_logical_h = monitor.logical_height().max(1.0);
        let mon_phys_w = monitor.width.max(1) as f32;
        let mon_phys_h = monitor.height.max(1) as f32;
        let mon_area = mon_logical_w * mon_logical_h;

        let (has_left_neighbor, has_right_neighbor) = detect_monitor_neighbors(monitor, monitor_layout);

        // Classify windows: visible on this monitor vs dormant (minimized/other desktop)
        let mut visible_sorted: Vec<&WindowRect> = Vec::with_capacity(windows.len());
        let mut dormant_ids: Vec<u32> = Vec::new();

        for w in windows {
            if w.width == 0 || w.height == 0 || is_own_overlay_class(&w.app_class) {
                continue;
            }
            let oid = window_owner_id(w.id);
            if w.is_minimized || w.is_on_other_desktop {
                dormant_ids.push(oid);
                continue;
            }

            let lx = (w.x - monitor.x) as f32;
            let ly = (w.y - monitor.y) as f32;
            let lw = w.width as f32;
            let lh = w.height as f32;

            if lx + lw <= 0.0 || ly + lh <= 0.0 || lx >= mon_logical_w || ly >= mon_logical_h {
                continue;
            }

            if w.is_desktop_or_panel {
                let clipped_w = (lx + lw).min(mon_logical_w) - lx.max(0.0);
                let clipped_h = (ly + lh).min(mon_logical_h) - ly.max(0.0);
                if clipped_w.max(0.0) * clipped_h.max(0.0) >= mon_area * 0.88 {
                    continue;
                }
            }

            visible_sorted.push(w);
        }

        visible_sorted.sort_by_key(|w| w.z_order);

        // Move active or parked windows that became minimized / switched workspace into dormant cache.
        for oid in dormant_ids {
            if let Some(st) = self.active.remove(&oid) {
                self.dormant.insert(
                    oid,
                    DormantLedge {
                        state: st,
                        last_used_seq: self.seq,
                    },
                );
            } else if let Some(pk) = self.parked.remove(&oid) {
                self.dormant.insert(
                    oid,
                    DormantLedge {
                        state: pk.state,
                        last_used_seq: self.seq,
                    },
                );
            }
        }
        self.trim_dormant_cache();

        // Z-order-only changes (raise/lower, focus click) must re-rasterize the mask even when no
        // window geometry changed, otherwise snowdrifts/icicles stay pinned above a covered window.
        let stack: Vec<u32> = visible_sorted
            .iter()
            .map(|w| window_owner_id(w.id))
            .collect();
        let mut mask_dirty = stack != self.last_stack;
        self.last_stack = stack;

        let mut next_active: HashMap<u32, LedgeState> = HashMap::with_capacity(visible_sorted.len());
        let mut gpu_windows = Vec::with_capacity(visible_sorted.len().min(MAX_WINDOW_SLOTS));
        let mut metas = vec![GpuLedgeMeta::default(); MAX_LEDGE_SLOTS];
        let mut deltas = Vec::with_capacity(16);
        let mut any_interactive = false;
        let mut any_slabs_emitted = false;

        for w in visible_sorted {
            let oid = window_owner_id(w.id);
            if next_active.contains_key(&oid) {
                continue;
            }

            let cur_pos = Vec2::new((w.x - monitor.x) as f32, (w.y - monitor.y) as f32);
            let cur_size = Vec2::new(w.width as f32, w.height as f32);
            let corner_radius_logical = if rounded_corners
                && !w.is_fullscreen
                && !w.is_maximized
                && !w.is_desktop_or_panel
            {
                corner_radius_cfg.clamp(0.0, (cur_size.x * 0.25).min(cur_size.y * 0.25))
            } else {
                0.0
            };

            let mut st = if let Some(existing) = self.active.remove(&oid) {
                existing
            } else if let Some(parked) = self.parked.remove(&oid) {
                let mut s = parked.state;
                s.airborne = false;
                s.reversal_timer = 0.0;
                s.pos_stale_secs = POS_STALE_HOLD_SECS;
                s
            } else if let Some(dormant) = self.dormant.remove(&oid) {
                let mut s = dormant.state;
                s.raw_pos = cur_pos;
                s.raw_size = cur_size;
                s.last_distinct_pos = cur_pos;
                s.pos_stale_secs = POS_STALE_HOLD_SECS;
                s.smooth_vel = Vec2::ZERO;
                s.smooth_acc = Vec2::ZERO;
                s.offset = Vec2::ZERO;
                s.offset_vel = Vec2::ZERO;
                s.airborne = false;
                s.cap_world_y = cur_pos.y;
                s.cap_vel = Vec2::ZERO;
                s.reversal_timer = 0.0;
                s.agitation = 0.0;
                s.regrowth_t = 0.0;
                mask_dirty = true;
                s
            } else {
                let Some(slot_idx) = self.alloc_slot() else {
                    continue;
                };
                mask_dirty = true;
                LedgeState {
                    slot_idx,
                    z_rank: 0,
                    raw_pos: cur_pos,
                    raw_size: cur_size,
                    last_distinct_pos: cur_pos,
                    pos_stale_secs: POS_STALE_HOLD_SECS,
                    smooth_vel: Vec2::ZERO,
                    smooth_acc: Vec2::ZERO,
                    offset: Vec2::ZERO,
                    offset_vel: Vec2::ZERO,
                    airborne: false,
                    cap_world_y: cur_pos.y,
                    cap_vel: Vec2::ZERO,
                    resize_drift_px: 0.0,
                    swing_dir: Vec2::ZERO,
                    reversal_timer: 0.0,
                    agitation: 0.0,
                    shake_intensity: 0.0,
                    regrowth_t: REGROWTH_SECS,
                    is_panel: w.is_desktop_or_panel,
                    is_fullscreen: w.is_fullscreen,
                    is_maximized: w.is_maximized,
                    corner_radius_logical,
                    needs_clear: true,
                }
            };

            st.is_panel = w.is_desktop_or_panel;
            st.is_fullscreen = w.is_fullscreen;
            st.is_maximized = w.is_maximized;
            st.corner_radius_logical = corner_radius_logical;
            st.regrowth_t = (st.regrowth_t + dt).min(REGROWTH_SECS);
            let regrowth_alpha = (st.regrowth_t / REGROWTH_SECS).clamp(0.0, 1.0);

            let (col_width_logical, col_count) = col_width_for_logical_width(cur_size.x);
            let mut flags = LEDGE_FLAG_ACTIVE;
            if st.is_panel {
                flags |= LEDGE_FLAG_IS_PANEL;
            }
            if st.needs_clear {
                flags |= LEDGE_FLAG_CLEAR_SLOT;
                st.needs_clear = false;
            }

            let prev_raw = st.raw_pos;
            let width_changed = (cur_size.x - st.raw_size.x).abs() > 0.5;
            let height_changed = (cur_size.y - st.raw_size.y).abs() > 0.5;
            let width_shrank = cur_size.x + 0.5 < st.raw_size.x;
            let mut col_shift: i32 = 0;

            // Emission transform (overridden on BREAK_LOOSE / TELEPORTED so detached
            // snow slabs spawn at the exact hovering or pre-jump world coordinates & velocity).
            let mut emit_origin = cur_pos;
            let emit_offset;
            let emit_vel;

            if width_changed || height_changed {
                // Resize: keep snow stationary in world space via subpixel drift + column shift.
                let dx_left = cur_pos.x - st.raw_pos.x;
                st.resize_drift_px += dx_left;
                let shift = (st.resize_drift_px / col_width_logical).trunc() as i32;
                if shift != 0 {
                    col_shift -= shift;
                    st.resize_drift_px -= (shift as f32) * col_width_logical;
                }
                if width_shrank || col_shift != 0 {
                    any_slabs_emitted = true;
                }
                st.last_distinct_pos = cur_pos;
                st.pos_stale_secs = POS_STALE_HOLD_SECS;
                st.smooth_vel = Vec2::ZERO;
                st.smooth_acc = Vec2::ZERO;
                st.airborne = false;
                st.offset = Vec2::ZERO;
                st.offset_vel = Vec2::ZERO;
                st.cap_world_y = cur_pos.y;
                st.cap_vel = Vec2::ZERO;
                st.reversal_timer = 0.0;
                st.raw_pos = cur_pos;
                st.raw_size = cur_size;
                mask_dirty = true;
                emit_origin = cur_pos;
                emit_offset = Vec2::ZERO;
                emit_vel = Vec2::ZERO;
            } else {
                let raw_delta = cur_pos - st.raw_pos;
                let inst_speed = raw_delta.length() / dt;

                if inst_speed > JUMP_SPEED_PX_S && raw_delta.length() > JUMP_MIN_DIST_PX {
                    // Teleport / snap / tile: drop cohesive snow slabs at the window's PREVIOUS
                    // world location instead of streaking across the screen or erasing them.
                    flags |= LEDGE_FLAG_TELEPORTED;
                    emit_origin = prev_raw;
                    emit_offset = st.offset;
                    emit_vel = if st.airborne {
                        st.cap_vel
                    } else {
                        st.smooth_vel * 0.25
                    };
                    st.last_distinct_pos = cur_pos;
                    st.pos_stale_secs = POS_STALE_HOLD_SECS;
                    st.smooth_vel = Vec2::ZERO;
                    st.smooth_acc = Vec2::ZERO;
                    st.offset = Vec2::ZERO;
                    st.offset_vel = Vec2::ZERO;
                    st.airborne = false;
                    st.cap_world_y = cur_pos.y;
                    st.cap_vel = Vec2::ZERO;
                    st.reversal_timer = 0.0;
                    st.agitation = 0.0;
                    st.shake_intensity = 0.0;
                    mask_dirty = true;
                    any_slabs_emitted = true;
                } else {
                    // Staircase-proof velocity & acceleration tracking: measures velocity across
                    // the real elapsed time between compositor snapshots (`accum_dt`) and holds
                    // velocity steady during the 16..33 ms gap between snapshots so high-refresh
                    // monitors (120..240 Hz) never suffer phantom acceleration spikes or jitter.
                    let moved_delta = cur_pos - st.last_distinct_pos;
                    let prev_vel = st.smooth_vel;
                    if moved_delta.length_squared() > 0.01 {
                        // When actively moving between compositor ticks, divide by the real
                        // elapsed time since the previous snapshot (`pos_stale_secs + dt`).
                        // After a genuine rest (`> POS_STALE_HOLD_SECS`), don't dilute the first
                        // drag frame by seconds of idle time, and seed gentle drag starts so
                        // calm 300 px/s dragging never produces a startup acceleration spike.
                        let was_idle = st.pos_stale_secs >= POS_STALE_HOLD_SECS;
                        let accum_dt = if was_idle {
                            dt.max(0.016)
                        } else {
                            (st.pos_stale_secs + dt).max(0.012)
                        };
                        let inst_vel = (moved_delta / accum_dt).clamp_length_max(6000.0);
                        if was_idle && inst_vel.length() <= 450.0 {
                            st.smooth_vel = inst_vel;
                            st.smooth_acc = Vec2::ZERO;
                        } else {
                            let vel_blend = (1.0 - (-accum_dt / 0.026).exp()).clamp(0.32, 0.90);
                            st.smooth_vel = st.smooth_vel.lerp(inst_vel, vel_blend);
                            let inst_acc =
                                ((st.smooth_vel - prev_vel) / accum_dt).clamp_length_max(12_000.0);
                            st.smooth_acc = st.smooth_acc.lerp(inst_acc, 0.45);
                        }
                        st.last_distinct_pos = cur_pos;
                        st.pos_stale_secs = 0.0;
                        any_interactive = true;
                    } else {
                        st.pos_stale_secs += dt;
                        if st.pos_stale_secs <= POS_STALE_HOLD_SECS {
                            st.smooth_acc *= (-dt * 16.0).exp();
                            if st.smooth_vel.length_squared() > 1.0 {
                                any_interactive = true;
                            }
                        } else {
                            st.smooth_vel *= (-dt * 24.0).exp();
                            if st.smooth_vel.length() < 2.0 {
                                st.smooth_vel = Vec2::ZERO;
                            } else {
                                any_interactive = true;
                            }
                            let inst_acc =
                                ((st.smooth_vel - prev_vel) / dt).clamp_length_max(12_000.0);
                            st.smooth_acc = st.smooth_acc.lerp(inst_acc, 0.40);
                            if st.smooth_vel == Vec2::ZERO {
                                st.smooth_acc *= (-dt * 24.0).exp();
                            }
                        }
                    }

                    let acc = st.smooth_acc;

                    // Oscillatory shake detection on *velocity* direction reversals:
                    // a single linear drag-and-stop never reverses velocity, so it NEVER
                    // falsely crumbles the snowcap; true back-and-forth shaking does.
                    st.reversal_timer = (st.reversal_timer - dt).max(0.0);
                    let acc_mag = acc.length();
                    let vel_speed = st.smooth_vel.length();
                    if vel_speed > SHAKE_MIN_VEL_PX_S {
                        let v_dir = st.smooth_vel / vel_speed;
                        if st.swing_dir.length_squared() > 0.5 && v_dir.dot(st.swing_dir) < -0.45 {
                            if st.reversal_timer > 0.0 {
                                let impulse =
                                    ((acc_mag / 1400.0).max(vel_speed / 260.0)) * shake_sensitivity;
                                st.agitation = (st.agitation + impulse).min(4.0);
                            }
                            st.reversal_timer = REVERSAL_WINDOW_SECS;
                            st.swing_dir = v_dir;
                        } else if st.swing_dir.length_squared() < 0.5 {
                            st.swing_dir = v_dir;
                        }
                    } else if st.reversal_timer <= 0.0 {
                        st.swing_dir = Vec2::ZERO;
                    }
                    st.agitation *= (-dt / AGITATION_TAU_SECS).exp();
                    if st.agitation < 0.01 {
                        st.agitation = 0.0;
                    }
                    if st.agitation > 0.35 {
                        any_slabs_emitted = true;
                    }
                    st.shake_intensity = (st.agitation * 1.4
                        + (acc_mag / 14_000.0) * shake_sensitivity)
                        .clamp(0.0, 4.0);

                    // Rigid-body snowcap inertia & world-space free-fall detachment
                    let sens = shake_sensitivity.max(0.15);
                    let eff_grip = GRIP / sens;
                    let eff_adhesion = ADHESION_PX_S2 / sens;

                    if st.airborne {
                        // Free-falling intact snowcap chasing the window under true gravity.
                        // Keep `offset.x` within subpixel bounds so `fs_drifts` never clips at
                        // the side edge while hovering.
                        st.cap_vel.y = (st.cap_vel.y + GRAVITY_PX_S2 * dt).min(640.0);
                        st.cap_vel.x *= (-dt * 1.6).exp();
                        st.cap_world_y += st.cap_vel.y * dt;

                        st.offset.y = cur_pos.y - st.cap_world_y;
                        st.offset.x *= (-dt * 4.0).exp();
                        any_interactive = true;

                        if st.offset.y <= 0.0 {
                            // Caught up and landed softly back on top of the window!
                            st.offset.y = 0.0;
                            st.airborne = false;
                            st.cap_world_y = cur_pos.y;
                            st.offset_vel = Vec2::ZERO;
                            emit_offset = st.offset;
                            emit_vel = st.smooth_vel;
                        } else if st.offset.y > DETACH_SLAB_LIFT_PX {
                            // Window pulled away far enough: hand off seamlessly into cohesive
                            // free-falling `SnowSlab` bodies at exact hovering Y & velocity!
                            flags |= LEDGE_FLAG_BREAK_LOOSE;
                            emit_origin = cur_pos;
                            emit_offset = Vec2::new(0.0, st.offset.y);
                            emit_vel = Vec2::new(st.cap_vel.x * 0.20, st.cap_vel.y);
                            st.airborne = false;
                            st.offset = Vec2::ZERO;
                            st.offset_vel = Vec2::ZERO;
                            st.cap_world_y = cur_pos.y;
                            st.cap_vel = Vec2::ZERO;
                            any_slabs_emitted = true;
                        } else {
                            emit_offset = st.offset;
                            emit_vel = st.cap_vel;
                        }
                    } else {
                        // Attached to window top: horizontal static/kinetic friction + vertical lift test.
                        let pressure = (GRAVITY_PX_S2 - acc.y).max(160.0);
                        let inert_x = -acc.x;
                        let static_thresh = eff_grip * pressure;
                        if inert_x.abs() > static_thresh {
                            let kinetic_thresh = static_thresh * KINETIC_GRIP_RATIO;
                            let excess = inert_x - inert_x.signum() * kinetic_thresh;
                            st.offset_vel.x += excess * 0.45 * dt;
                        } else {
                            st.offset_vel.x *= (-dt * SLIP_DAMPING).exp();
                            if st.offset_vel.x.abs() < 4.0 {
                                st.offset.x *= (-dt * 3.5).exp();
                            }
                        }
                        st.offset.x += st.offset_vel.x * dt;

                        let slide_cols = (st.offset.x / col_width_logical).trunc() as i32;
                        if slide_cols != 0 {
                            col_shift += slide_cols;
                            st.offset.x -= (slide_cols as f32) * col_width_logical;
                            any_slabs_emitted = true;
                        }
                        st.offset.x = st.offset.x.clamp(-col_width_logical, col_width_logical);
                        if st.offset.x.abs() > 0.02 || st.offset_vel.x.abs() > 1.0 {
                            any_interactive = true;
                        }

                        // Check vertical unsticking when window accelerates downward faster than g + adhesion.
                        let downward_pull = acc.y - (GRAVITY_PX_S2 + eff_adhesion);
                        if downward_pull > 0.0 && raw_delta.y > 0.25 {
                            st.airborne = true;
                            st.cap_vel = Vec2::new(
                                prev_vel.x * 0.25,
                                (prev_vel.y.max(0.0) * 0.35 + GRAVITY_PX_S2 * dt).min(640.0),
                            );
                            st.cap_world_y = prev_raw.y + st.cap_vel.y * dt;
                            st.offset.y = (cur_pos.y - st.cap_world_y).max(0.5);
                            st.offset.x = 0.0;
                            any_interactive = true;
                            if st.offset.y > DETACH_SLAB_LIFT_PX {
                                flags |= LEDGE_FLAG_BREAK_LOOSE;
                                emit_origin = cur_pos;
                                emit_offset = Vec2::new(0.0, st.offset.y);
                                emit_vel = st.cap_vel;
                                st.airborne = false;
                                st.offset = Vec2::ZERO;
                                st.offset_vel = Vec2::ZERO;
                                st.cap_world_y = cur_pos.y;
                                st.cap_vel = Vec2::ZERO;
                                any_slabs_emitted = true;
                            } else {
                                emit_offset = st.offset;
                                emit_vel = st.cap_vel;
                            }
                        } else {
                            st.offset.y = 0.0;
                            st.offset_vel.y = 0.0;
                            st.cap_world_y = cur_pos.y;
                            emit_offset = st.offset;
                            emit_vel = st.smooth_vel + st.offset_vel;
                        }
                    }
                }
                st.raw_pos = cur_pos;
                st.raw_size = cur_size;
            }

            // Screen-edge snow scraping when window is pushed past an outer monitor border.
            let mut scrape_cols: u32 = 0;
            let dx_raw = cur_pos.x - prev_raw.x;
            if !has_left_neighbor && cur_pos.x < 0.0 && dx_raw < -0.25 {
                let over_cols = ((-dx_raw) / col_width_logical).ceil() as u32;
                if over_cols > 0 {
                    flags |= LEDGE_FLAG_SCRAPE_LEFT;
                    scrape_cols = over_cols.min(col_count / 2);
                    any_slabs_emitted = true;
                }
            } else if !has_right_neighbor
                && cur_pos.x + cur_size.x > mon_logical_w
                && dx_raw > 0.25
            {
                let over_cols = (dx_raw / col_width_logical).ceil() as u32;
                if over_cols > 0 {
                    flags |= LEDGE_FLAG_SCRAPE_RIGHT;
                    scrape_cols = over_cols.min(col_count / 2);
                    any_slabs_emitted = true;
                }
            }

            if (cur_pos - prev_raw).length_squared() > 0.01 {
                mask_dirty = true;
                let dx_phys = (cur_pos.x - prev_raw.x) * scale;
                let dy_phys = (cur_pos.y - prev_raw.y) * scale;
                deltas.push(GpuWindowDelta {
                    owner_id: oid,
                    dx_cells: (dx_phys / cell_px.max(1.0)).round() as i32,
                    dy_cells: (dy_phys / cell_px.max(1.0)).round() as i32,
                    flags: 0,
                    dx_px: dx_phys,
                    dy_px: dy_phys,
                    shake_intensity: st.shake_intensity,
                    _pad0: 0,
                });
            } else if st.shake_intensity > 0.8 {
                deltas.push(GpuWindowDelta {
                    owner_id: oid,
                    dx_cells: 0,
                    dy_cells: 0,
                    flags: 0,
                    dx_px: 0.0,
                    dy_px: 0.0,
                    shake_intensity: st.shake_intensity,
                    _pad0: 0,
                });
            }

            let min_x_phys = cur_pos.x * scale;
            let min_y_phys = cur_pos.y * scale;
            let max_x_phys = (cur_pos.x + cur_size.x) * scale;
            let max_y_phys = (cur_pos.y + cur_size.y) * scale;
            let corner_phys = st.corner_radius_logical * scale;

            let mut w_flags = 0u32;
            if st.is_panel {
                w_flags |= 1;
            }
            if st.is_fullscreen {
                w_flags |= 2;
            }
            if st.is_maximized {
                w_flags |= 4;
            }

            let z_rank = gpu_windows.len() as u32 + 1;
            st.z_rank = z_rank;
            if gpu_windows.len() < MAX_WINDOW_SLOTS {
                gpu_windows.push(GpuWindowRect {
                    min_x: min_x_phys,
                    min_y: min_y_phys,
                    max_x: max_x_phys,
                    max_y: max_y_phys,
                    owner_id: oid,
                    flags: w_flags,
                    slot_idx: st.slot_idx as u32,
                    corner_radius_px: corner_phys,
                });
            }

            let combined_vel = emit_vel * scale;
            metas[st.slot_idx] = GpuLedgeMeta {
                origin_x: emit_origin.x * scale,
                origin_y: emit_origin.y * scale,
                width_px: cur_size.x * scale,
                col_width_px: col_width_logical * scale,
                offset_x: emit_offset.x * scale,
                offset_y: emit_offset.y * scale,
                vel_x: combined_vel.x,
                vel_y: combined_vel.y,
                col_count,
                col_shift,
                agitation: st.agitation,
                regrowth_alpha,
                corner_radius_px: corner_phys,
                scrape_cols,
                // Upper 16 bits carry the window's mask rank so shed slabs/clumps/shard particles
                // can be occluded by windows above their source.
                flags: flags | (z_rank << 16),
                max_drift_px: max_drift_px * scale,
            };

            next_active.insert(oid, st);
        }

        // Any active window missing this frame enters 0.25s parking grace before bursting clumps.
        for (missing_id, st) in self.active.drain() {
            mask_dirty = true;
            self.parked.insert(
                missing_id,
                ParkedLedge {
                    state: st,
                    remaining_secs: PARKING_GRACE_SECS,
                },
            );
        }

        // Tick parked timers; expired parked windows truly closed -> emit CLOSE_BURST & free slot!
        let mut expired_ids = Vec::new();
        for (pid, pk) in self.parked.iter_mut() {
            pk.remaining_secs -= dt;
            if pk.remaining_secs <= 0.0 {
                expired_ids.push(*pid);
            }
        }
        for pid in expired_ids {
            if let Some(pk) = self.parked.remove(&pid) {
                let (col_w_l, col_count) = col_width_for_logical_width(pk.state.raw_size.x);
                let close_vel = if pk.state.airborne {
                    pk.state.cap_vel
                } else {
                    pk.state.smooth_vel * 0.30
                };
                metas[pk.state.slot_idx] = GpuLedgeMeta {
                    origin_x: pk.state.raw_pos.x * scale,
                    origin_y: pk.state.raw_pos.y * scale,
                    width_px: pk.state.raw_size.x * scale,
                    col_width_px: col_w_l * scale,
                    offset_x: pk.state.offset.x * scale,
                    offset_y: pk.state.offset.y * scale,
                    vel_x: close_vel.x * scale,
                    vel_y: close_vel.y * scale,
                    col_count,
                    col_shift: 0,
                    agitation: 0.0,
                    regrowth_alpha: 1.0,
                    corner_radius_px: pk.state.corner_radius_logical * scale,
                    scrape_cols: 0,
                    flags: LEDGE_FLAG_ACTIVE
                        | LEDGE_FLAG_CLOSE_BURST
                        | LEDGE_FLAG_CLEAR_SLOT
                        | (pk.state.z_rank << 16),
                    max_drift_px: max_drift_px * scale,
                };
                deltas.push(GpuWindowDelta {
                    owner_id: pid,
                    dx_cells: 0,
                    dy_cells: 0,
                    flags: 1, // DELTA_REMOVED for icicles
                    dx_px: 0.0,
                    dy_px: 0.0,
                    shake_intensity: 0.0,
                    _pad0: 0,
                });
                self.free_slots.push(pk.state.slot_idx);
                any_interactive = true;
                any_slabs_emitted = true;
            }
        }

        self.active = next_active;

        // Configure dedicated Floor Ledge in slot 255
        let (floor_col_w_l, floor_cols) = col_width_for_logical_width(mon_logical_w);
        let mut floor_flags = LEDGE_FLAG_ACTIVE | LEDGE_FLAG_IS_FLOOR | LEDGE_FLAG_IS_PANEL;
        if !self.floor_cleared {
            floor_flags |= LEDGE_FLAG_CLEAR_SLOT;
            self.floor_cleared = true;
        }
        metas[FLOOR_LEDGE_SLOT] = GpuLedgeMeta {
            origin_x: 0.0,
            origin_y: mon_phys_h,
            width_px: mon_phys_w,
            col_width_px: floor_col_w_l * scale,
            offset_x: 0.0,
            offset_y: 0.0,
            vel_x: 0.0,
            vel_y: 0.0,
            col_count: floor_cols,
            col_shift: 0,
            agitation: 0.0,
            regrowth_alpha: 1.0,
            corner_radius_px: 0.0,
            scrape_cols: 0,
            flags: floor_flags,
            max_drift_px: max_drift_px * scale,
        };

        LedgeStepOutput {
            gpu_windows,
            ledge_metas: metas,
            deltas,
            mask_dirty,
            any_interactive,
            any_slabs_emitted,
        }
    }
}

fn detect_monitor_neighbors(monitor: &MonitorInfo, layout: &[MonitorInfo]) -> (bool, bool) {
    let mut left = false;
    let mut right = false;
    let my_left = monitor.x;
    let my_right = monitor.x + monitor.logical_width().round() as i32;
    let my_top = monitor.y;
    let my_bottom = monitor.y + monitor.logical_height().round() as i32;

    for other in layout {
        if other.id == monitor.id {
            continue;
        }
        let o_left = other.x;
        let o_right = other.x + other.logical_width().round() as i32;
        let o_top = other.y;
        let o_bottom = other.y + other.logical_height().round() as i32;
        let y_overlap = my_top < o_bottom && my_bottom > o_top;
        if !y_overlap {
            continue;
        }
        if (o_right - my_left).abs() <= 4 {
            left = true;
        }
        if (o_left - my_right).abs() <= 4 {
            right = true;
        }
    }
    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_monitor() -> MonitorInfo {
        MonitorInfo {
            id: 1,
            name: "DP-1".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    fn win(id: u64, x: i32, y: i32, w: u32, h: u32) -> WindowRect {
        WindowRect {
            id,
            x,
            y,
            width: w,
            height: h,
            z_order: 1,
            app_class: "test".into(),
            ..Default::default()
        }
    }

    #[test]
    fn separates_resize_from_move_and_preserves_dormant_on_workspace_switch() {
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();

        let w0 = win(42, 200, 200, 500, 400);
        let out0 = tracker.step(&mon, std::slice::from_ref(&mon), &[w0], 0.016, 1.0, true, 6.0, 26.0, 3.0);
        assert_eq!(out0.gpu_windows.len(), 1);
        let slot = out0.gpu_windows[0].slot_idx as usize;
        assert_ne!(out0.ledge_metas[slot].flags & LEDGE_FLAG_CLEAR_SLOT, 0);

        // Resize left edge by -20px (width grows by 20px): snow should shift right (+10 cols) to stay in world space
        let w_resized = win(42, 180, 200, 520, 400);
        let out1 = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[w_resized],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        assert_eq!(out1.ledge_metas[slot].col_shift, 10);
        assert_eq!(out1.ledge_metas[slot].agitation, 0.0);

        // Move window horizontally -> origin_x must track cur_pos immediately with zero drag lag
        let w_moved = win(42, 260, 200, 520, 400);
        let out_move = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[w_moved],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        assert!((out_move.ledge_metas[slot].origin_x - 260.0).abs() < 1e-3);
        assert!((out_move.gpu_windows[0].min_x - 260.0).abs() < 1e-3);

        // Switch to another desktop -> window goes dormant (no close burst, slot preserved)
        let mut w_other = win(42, 180, 200, 520, 400);
        w_other.is_on_other_desktop = true;
        let out2 = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[w_other],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        assert!(out2.gpu_windows.is_empty());
        assert_eq!(out2.ledge_metas[slot].flags & LEDGE_FLAG_CLOSE_BURST, 0);

        // Return to desktop -> same slot wakes up with regrowth_alpha < 1.0
        let w_back = win(42, 180, 200, 520, 400);
        let out3 = tracker.step(&mon, std::slice::from_ref(&mon), &[w_back], 0.016, 1.0, true, 6.0, 26.0, 3.0);
        assert_eq!(out3.gpu_windows[0].slot_idx as usize, slot);
        assert!(out3.ledge_metas[slot].regrowth_alpha < 0.2);
        assert_eq!(out3.ledge_metas[slot].flags & LEDGE_FLAG_CLEAR_SLOT, 0);
    }

    #[test]
    fn z_order_change_alone_dirties_mask() {
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();
        let mut low = win(1, 100, 100, 500, 400);
        low.z_order = 0;
        let mut high = win(2, 200, 200, 500, 400);
        high.z_order = 1;

        let first = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[low.clone(), high.clone()],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        assert!(first.mask_dirty, "initial stack must build the mask");
        for (idx, gw) in first.gpu_windows.iter().enumerate() {
            let rank = (first.ledge_metas[gw.slot_idx as usize].flags >> 16) & 0xFFFF;
            assert_eq!(rank, idx as u32 + 1, "ledge must carry its mask Z rank");
        }

        let steady = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[low.clone(), high.clone()],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        assert!(!steady.mask_dirty, "unchanged stack must not re-rasterize");

        // Raise the lower window without moving/resizing: occlusion edges changed.
        low.z_order = 2;
        let raised = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[low, high],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        assert!(raised.mask_dirty, "z-order-only change must re-rasterize the mask");
        for (idx, gw) in raised.gpu_windows.iter().enumerate() {
            let rank = (raised.ledge_metas[gw.slot_idx as usize].flags >> 16) & 0xFFFF;
            assert_eq!(rank, idx as u32 + 1, "raised stack must re-rank ledges");
        }
    }

    #[test]
    fn detects_oscillatory_shake_and_parking_close_burst() {
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();
        let mut x = 400;
        let _ = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(7, x, 300, 400, 300)],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        let slot = tracker.active.get(&window_owner_id(7)).unwrap().slot_idx;

        // Shake back and forth
        for step in 0..8 {
            x = if step % 2 == 0 { 520 } else { 360 };
            let _ = tracker.step(
                &mon,
                std::slice::from_ref(&mon),
                &[win(7, x, 300, 400, 300)],
                0.016,
                1.0,
                true,
                6.0,
                26.0,
                3.0,
            );
        }
        let ag = tracker.active.get(&window_owner_id(7)).unwrap().agitation;
        assert!(ag > 0.5, "expected oscillatory agitation > 0.5, got {ag}");

        // Close window -> enters 0.25s parking first (no immediate burst)
        let out_park = tracker.step(&mon, std::slice::from_ref(&mon), &[], 0.05, 1.0, true, 6.0, 26.0, 3.0);
        assert_eq!(out_park.ledge_metas[slot].flags & LEDGE_FLAG_CLOSE_BURST, 0);

        // After 0.30s -> triggers close burst + clears slot
        for _ in 0..6 {
            let out_burst = tracker.step(&mon, std::slice::from_ref(&mon), &[], 0.05, 1.0, true, 6.0, 26.0, 3.0);
            if (out_burst.ledge_metas[slot].flags & LEDGE_FLAG_CLOSE_BURST) != 0 {
                assert!(out_burst.any_slabs_emitted);
                return;
            }
        }
        panic!("expected close burst after parking grace elapsed");
    }

    #[test]
    fn single_linear_drag_and_stop_does_not_trigger_agitation() {
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();
        let mut x = 200;
        let _ = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(11, x, 200, 480, 320)],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        let slot = tracker.active.get(&window_owner_id(11)).unwrap().slot_idx;

        // Smooth linear drag to the right, then stop cleanly (only 1 reversal: start -> stop).
        for frame in 0..24 {
            if frame < 14 {
                x += 12;
            }
            let out = tracker.step(
                &mon,
                std::slice::from_ref(&mon),
                &[win(11, x, 200, 480, 320)],
                0.016,
                1.0,
                true,
                6.0,
                26.0,
                3.0,
            );
            assert_eq!(
                out.ledge_metas[slot].flags & LEDGE_FLAG_BREAK_LOOSE,
                0,
                "horizontal drag must not break cap loose vertically"
            );
            assert_eq!(
                out.ledge_metas[slot].agitation, 0.0,
                "single start-and-stop drag must not falsely trigger shake agitation (frame {frame})"
            );
        }
    }

    #[test]
    fn downward_yank_hovers_then_hands_off_with_exact_offset_and_velocity() {
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();
        let mut y = 120;
        let _ = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(22, 300, y, 480, 300)],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        let slot = tracker.active.get(&window_owner_id(22)).unwrap().slot_idx;

        let mut saw_hover = false;
        let mut saw_handoff = false;
        for step in 0..16 {
            y += if step == 0 { 8 } else { 14 }; // brisk downward pull ramping past gravity
            let out = tracker.step(
                &mon,
                std::slice::from_ref(&mon),
                &[win(22, 300, y, 480, 300)],
                0.016,
                1.0,
                true,
                6.0,
                26.0,
                3.0,
            );
            let m = out.ledge_metas[slot];
            if (m.flags & LEDGE_FLAG_BREAK_LOOSE) != 0 {
                assert!(
                    m.offset_y > DETACH_SLAB_LIFT_PX,
                    "handoff frame must preserve hovering offset_y > {DETACH_SLAB_LIFT_PX}, got {}",
                    m.offset_y
                );
                assert!(m.vel_y > 0.0, "handoff must preserve downward falling velocity");
                assert!(out.any_slabs_emitted);
                saw_handoff = true;
                break;
            } else if m.offset_y > 1.0 {
                saw_hover = true;
            }
        }
        assert!(saw_hover, "expected snowcap to visibly hover before slab handoff");
        assert!(saw_handoff, "expected sustained downward yank to hand off into slabs");
    }

    #[test]
    fn brief_downward_dip_lets_hovering_cap_land_back_intact() {
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();
        let mut y = 120;
        let _ = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(33, 300, y, 480, 300)],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        let slot = tracker.active.get(&window_owner_id(33)).unwrap().slot_idx;

        // One quick 8px downward dip (hovers < DETACH_SLAB_LIFT_PX), then stop.
        y += 8;
        let out_dip = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(33, 300, y, 480, 300)],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        assert!(
            out_dip.ledge_metas[slot].offset_y > 1.0,
            "expected brief downward dip to lift cap off window"
        );
        assert_eq!(out_dip.ledge_metas[slot].flags & LEDGE_FLAG_BREAK_LOOSE, 0);

        let mut landed = false;
        for _ in 0..30 {
            let out = tracker.step(
                &mon,
                std::slice::from_ref(&mon),
                &[win(33, 300, y, 480, 300)],
                0.016,
                1.0,
                true,
                6.0,
                26.0,
                3.0,
            );
            assert_eq!(
                out.ledge_metas[slot].flags & LEDGE_FLAG_BREAK_LOOSE,
                0,
                "hovering cap should settle back intact instead of shattering"
            );
            if out.ledge_metas[slot].offset_y == 0.0 {
                landed = true;
                break;
            }
        }
        assert!(landed, "expected hovering cap to fall back onto window under gravity");
    }

    #[test]
    fn teleport_emits_slabs_at_previous_window_origin() {
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();
        let _ = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(44, 120, 180, 400, 300)],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        let slot = tracker.active.get(&window_owner_id(44)).unwrap().slot_idx;

        // Snap instantaneously across the screen.
        let out = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(44, 920, 420, 400, 300)],
            0.016,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        let m = out.ledge_metas[slot];
        assert_ne!(m.flags & LEDGE_FLAG_TELEPORTED, 0);
        assert!(out.any_slabs_emitted);
        assert!(
            (m.origin_x - 120.0).abs() < 1e-3 && (m.origin_y - 180.0).abs() < 1e-3,
            "teleported snow slabs must drop from previous window origin (120, 180), got ({}, {})",
            m.origin_x,
            m.origin_y
        );
    }

    #[test]
    fn high_refresh_staircase_drag_never_jitters_or_false_detaches() {
        // Simulate a 144 Hz display (dt = 7ms) receiving 60 Hz compositor window updates
        // (cur_pos advances by +5px every 3rd frame -> steady ~240 px/s gentle diagonal drag).
        let mon = test_monitor();
        let mut tracker = LedgeTracker::new();
        let mut x = 200;
        let mut y = 120;
        let _ = tracker.step(
            &mon,
            std::slice::from_ref(&mon),
            &[win(55, x, y, 500, 320)],
            0.007,
            1.0,
            true,
            6.0,
            26.0,
            3.0,
        );
        let slot = tracker.active.get(&window_owner_id(55)).unwrap().slot_idx;

        for frame in 0..60 {
            if frame % 3 == 0 {
                x += 5;
                y += 5;
            }
            let out = tracker.step(
                &mon,
                std::slice::from_ref(&mon),
                &[win(55, x, y, 500, 320)],
                0.007,
                1.0,
                true,
                6.0,
                26.0,
                3.0,
            );
            let m = out.ledge_metas[slot];
            assert_eq!(
                m.flags & LEDGE_FLAG_BREAK_LOOSE,
                0,
                "gentle 144Hz/60Hz staircase drag must never break loose (frame {frame})"
            );
            assert_eq!(
                m.offset_y, 0.0,
                "gentle 144Hz/60Hz staircase drag must never bounce offset_y (frame {frame}, got {})",
                m.offset_y
            );
            assert_eq!(
                m.agitation, 0.0,
                "gentle 144Hz/60Hz staircase drag must never trigger agitation (frame {frame})"
            );
        }
    }
}
