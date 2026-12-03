//! Rain, ballistic splashes, heavy falling drops, and wet-glass droplet simulation (`RainSim`).
//!
//! Simulates falling rain streaks with 2D wind + traveling squall waves + cursor vortex wake,
//! ballistic splashes & edge impact crowns, a dedicated `falling_drops` pool for detached drops,
//! running glass droplets with `pinned -> stick-slip` physics, `GlassDrop <-> GlassDrop` volume-
//! conserving coalescence, drying wet film trails, swelling/detaching hanging drops, cursor wiper
//! smearing, window shake/resize shedding, and an optional full-screen glass layer (`RainDropSurface`).

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use de_core::config::RainConfig;
use de_core::policy::is_own_overlay_class;
use de_core::types::{MonitorInfo, RainDropSurface, WindowRect};
use glam::Vec2;

const RAIN_GRAVITY: f32 = 900.0;
const SPRAY_REACH: f32 = 14.0;
const MAX_SPRAY_DEPTH: f32 = 42.0;
const RUN_SHARE: f32 = 0.045;
const SPECK_SHARE: f32 = 0.05;
const LARGEST_DROP: f32 = 10.0;
const HEAVY_HANGING: f32 = 2.0;
const MAX_GLASS_DROPS_PER_WIN: usize = 48;
const MAX_SPRAY_PER_WIN: usize = 56;
const MAX_BEADS_PER_WIN: usize = 96;
const MAX_FILM_PER_WIN: usize = 96;
const MAX_HANGING_PER_WIN: usize = 24;
const MAX_FALLING_DROPS: usize = 256;
const MAX_IMPACT_CROWNS: usize = 96;
const CROWN_DURATION_SECS: f32 = 0.12;
const CURSOR_VORTEX_RADIUS: f32 = 42.0;
const CURSOR_VORTEX_SPEED_MIN: f32 = 250.0;
/// Peak wet-film field amplitude (before the shader's 0.35 gain).
const FILM_FIELD_STRENGTH: f32 = 0.30;

/// Z-rank assigned to the virtual full-screen glass layer (strictly above all window z-ranks).
pub const SCREEN_GLASS_Z_RANK: u32 = 0xFFFF;

/// Packs a blob `kind` (low 8 bits) and window/screen `z_rank` (upper 16 bits) into `GpuGlassBlob.kind`.
#[inline]
pub const fn pack_glass_blob_kind(kind: u32, z_rank: u32) -> u32 {
    (kind & 0xFF) | ((z_rank & 0xFFFF) << 16)
}

/// Unpacks `(kind, z_rank)` from a packed `GpuGlassBlob.kind` word.
#[inline]
pub const fn unpack_glass_blob_kind(packed: u32) -> (u32, u32) {
    (packed & 0xFF, (packed >> 16) & 0xFFFF)
}

/// Uniform block for `rain_streaks.wgsl` (32 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default)]
pub struct GpuRainUniforms {
    pub screen_size: [f32; 2],
    pub premultiplied: u32,
    pub time_of_day_tint: f32,
    pub time_of_day_hour: f32,
    pub scale_factor: f32,
    pub _pad: [f32; 2],
}

/// Per-instance GPU payload for `rain_streaks.wgsl` (32 bytes).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default)]
pub struct GpuRainStreak {
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub length_px: f32,
    pub thickness_px: f32,
    pub alpha: f32,
    /// `0` = rain streak, `1` = ballistic splash, `2` = falling heavy drop, `3` = impact crown.
    pub kind: u32,
}

/// Per-instance GPU payload for `rain_glass.wgsl` (32 bytes).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default)]
pub struct GpuGlassBlob {
    pub pos: [f32; 2],
    pub radius_px: f32,
    pub stretch_y: f32,
    /// Metaball field amplitude; kept constant so size no longer depends on opacity.
    pub strength: f32,
    /// Packed `(blob_kind & 0xFF) | ((z_rank & 0xFFFF) << 16)`.
    /// Base kinds: `0` = droplet/bead/drop, `1` = hanging pear, `2` = wet film streak.
    pub kind: u32,
    pub angle: f32,
    /// Coverage multiplier independent of `strength`.
    pub alpha: f32,
}

/// External glass droplet injected by sibling effects (e.g. `CondensationSim` or `IciclesSim`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExternalGlassDrop {
    pub pos_logical: Vec2,
    pub radius: f32,
    pub window_id: Option<u64>,
}

/// Path segment swept by a moving `GlassDrop`, forwarded to `CondensationSim` to carve clear trails.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropWipeSegment {
    pub prev_pos_logical: Vec2,
    pub cur_pos_logical: Vec2,
    pub radius_logical: f32,
    pub window_id: Option<u64>,
}

#[derive(Debug, Clone)]
struct Streak {
    pos: Vec2,
    vel: Vec2,
    depth: f32,
    base_fall_speed: f32,
}

#[derive(Debug, Clone)]
struct Splash {
    pos: Vec2,
    vel: Vec2,
    life: f32,
    max_life: f32,
    size: f32,
}

#[derive(Debug, Clone)]
struct FallingDrop {
    pos: Vec2,
    vel: Vec2,
    radius: f32,
    mass: f32,
    life: f32,
    source_window_id: Option<u64>,
}

#[derive(Debug, Clone)]
struct ImpactCrown {
    pos: Vec2,
    radius: f32,
    life: f32,
    max_life: f32,
}

#[derive(Debug, Clone)]
struct Droplet {
    local_x: f32,
    local_y: f32,
    radius: f32,
    life: f32,
}

#[derive(Debug, Clone)]
struct GlassDrop {
    local_x: f32,
    local_y: f32,
    mass: f32,
    slip_threshold: f32,
    pinned: bool,
    vel_y: f32,
    steer_x: f32,
    stall_timer: f32,
    bulge: f32,
    jiggle: f32,
    last_bead_y: f32,
    last_film_y: f32,
    checked_cell_y: i32,
}

#[derive(Debug, Clone)]
struct Bead {
    local_x: f32,
    local_y: f32,
    radius: f32,
    life: f32,
}

#[derive(Debug, Clone)]
struct FilmPiece {
    local_x: f32,
    local_y: f32,
    width: f32,
    length: f32,
    angle: f32,
    life: f32,
    max_life: f32,
}

#[derive(Debug, Clone)]
struct HangingDrop {
    local_x: f32,
    mass: f32,
    stretch: f32,
}

#[derive(Debug, Clone, Default)]
struct WindowGlassState {
    spray: Vec<Droplet>,
    drops: Vec<GlassDrop>,
    beads: Vec<Bead>,
    film: Vec<FilmPiece>,
    hanging: Vec<HangingDrop>,
    prev_pos: Vec2,
    prev_size: Vec2,
    prev_vel: Vec2,
    initialized: bool,
}

impl WindowGlassState {
    fn clear_all(&mut self) {
        self.spray.clear();
        self.drops.clear();
        self.beads.clear();
        self.film.clear();
        self.hanging.clear();
    }

    fn is_empty(&self) -> bool {
        self.spray.is_empty()
            && self.drops.is_empty()
            && self.beads.is_empty()
            && self.film.is_empty()
            && self.hanging.is_empty()
    }
}

#[derive(Debug, Clone)]
struct VisWindow {
    id: u64,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    z_order: u32,
    corner_r: f32,
    is_panel: bool,
}

#[derive(Debug, Clone, Copy)]
struct GlassSurfaceMeta {
    window_id: Option<u64>,
    hash_seed: u64,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    corner_r: f32,
    allow_hanging: bool,
    z_rank: u32,
}

#[derive(Debug, Clone, Copy)]
struct GlassCaps {
    max_drops: usize,
    max_spray: usize,
    max_beads: usize,
    max_film: usize,
    max_hanging: usize,
}

pub struct RainOutput {
    pub streaks: Vec<GpuRainStreak>,
    pub glass_blobs: Vec<GpuGlassBlob>,
    pub wipe_trails: Vec<DropWipeSegment>,
    pub has_glass_drops: bool,
    pub active_falling_drops: usize,
    pub has_active_falling_drops: bool,
    pub any_lively: bool,
    pub any_interactive: bool,
}

struct Rng(u32);

impl Rng {
    fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(747_796_405)
            .wrapping_add(2_891_336_453);
        let word = ((self.0 >> ((self.0 >> 28) + 4)) ^ self.0).wrapping_mul(277_803_737);
        (word >> 22) ^ word
    }

    fn f32(&mut self) -> f32 {
        (self.next_u32() & 0x00FF_FFFF) as f32 / 16_777_216.0
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
}

fn hash2_u32(a: u64, b: i32, c: i32) -> f32 {
    let mut x = (a as u32)
        ^ ((b as u32).wrapping_mul(374_761_393))
        ^ ((c as u32).wrapping_mul(668_265_263));
    x = (x ^ (x >> 13)).wrapping_mul(1_274_126_177);
    x ^= x >> 16;
    (x & 0x00FF_FFFF) as f32 / 16_777_216.0
}

fn make_slip_threshold(rng: &mut Rng, drop_size: f32) -> f32 {
    5.2 * drop_size * rng.range(0.86, 1.14)
}

fn squall_wave_components(
    x: f32,
    depth: f32,
    time: f32,
    wind_x: f32,
    weather_gust: f32,
    gustiness: f32,
) -> (f32, f32) {
    let g = gustiness.clamp(0.0, 1.5);
    if g <= 0.001 && weather_gust.abs() <= 0.001 {
        return (0.0, 0.0);
    }
    let primary = (x * 0.003 - time * 1.4).sin();
    let harmonic = (x * 0.0075 - time * 2.3 + depth * 2.1).sin();
    let wave = primary * 0.72 + harmonic * 0.28;
    let wind_dir_scale = wind_x.abs().max(95.0) * if wind_x < -1.0 { -1.0 } else { 1.0 };
    let depth_factor = 0.5 + 0.5 * depth;
    let gust_drive = g * (1.0 + weather_gust.abs().clamp(0.0, 2.0) * 0.75);
    let vx = (wave * 0.55 * g + weather_gust * 0.45 * g.max(0.35)) * wind_dir_scale * depth_factor;
    let vy = wave * 150.0 * gust_drive * depth_factor;
    (vx, vy)
}

pub struct RainSim {
    streaks: Vec<Streak>,
    splashes: Vec<Splash>,
    falling_drops: Vec<FallingDrop>,
    crowns: Vec<ImpactCrown>,
    windows: HashMap<u64, WindowGlassState>,
    screen_glass: WindowGlassState,
    last_drop_surface: RainDropSurface,
    rng: Rng,
    prev_cursor_logical: Option<Vec2>,
    sim_time: f32,
}

impl Default for RainSim {
    fn default() -> Self {
        Self::new(0x51A7_900Du32)
    }
}

impl RainSim {
    pub fn new(seed: u32) -> Self {
        Self {
            streaks: Vec::new(),
            splashes: Vec::new(),
            falling_drops: Vec::new(),
            crowns: Vec::new(),
            windows: HashMap::new(),
            screen_glass: WindowGlassState::default(),
            last_drop_surface: RainDropSurface::Windows,
            rng: Rng(seed.max(1)),
            prev_cursor_logical: None,
            sim_time: 0.0,
        }
    }

    pub fn clear(&mut self) {
        self.streaks.clear();
        self.splashes.clear();
        self.falling_drops.clear();
        self.crowns.clear();
        self.windows.clear();
        self.screen_glass.clear_all();
        self.screen_glass.initialized = false;
    }

    /// Backwards-compatible wrapper around [`Self::step_rain`].
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        raw_windows: &[WindowRect],
        cursor_logical: Vec2,
        cursor_vel_logical: Vec2,
        wind_logical: Vec2,
        dt_secs: f32,
        rain_cfg: &RainConfig,
        rounded_corners: bool,
        corner_radius_cfg: f32,
        shake_sensitivity: f32,
        blow_gust: Option<(f32, f32)>,
    ) -> RainOutput {
        let next_time = self.sim_time + dt_secs.clamp(0.001, 0.05);
        self.step_rain(
            monitor,
            raw_windows,
            cursor_logical,
            cursor_vel_logical,
            wind_logical,
            dt_secs,
            rain_cfg,
            rounded_corners,
            corner_radius_cfg,
            shake_sensitivity,
            blow_gust,
            0.0,
            next_time,
            &[],
        )
    }

    /// Full rain, falling-drop, and wet-glass simulation step.
    #[allow(clippy::too_many_arguments)]
    pub fn step_rain(
        &mut self,
        monitor: &MonitorInfo,
        raw_windows: &[WindowRect],
        cursor_logical: Vec2,
        cursor_vel_logical: Vec2,
        wind_logical: Vec2,
        dt_secs: f32,
        rain_cfg: &RainConfig,
        rounded_corners: bool,
        corner_radius_cfg: f32,
        shake_sensitivity: f32,
        blow_gust: Option<(f32, f32)>,
        weather_gust: f32,
        time: f32,
        external_drops: &[ExternalGlassDrop],
    ) -> RainOutput {
        let dt = dt_secs.clamp(0.001, 0.05);
        self.sim_time = time;
        let scale = monitor.scale_factor.max(0.25);
        let mon_w = monitor.logical_width().max(1.0);
        let mon_h = monitor.logical_height().max(1.0);
        let glass_density = rain_cfg.glass_density.clamp(0.0, 2.0);
        let caps = GlassCaps {
            max_drops: (MAX_GLASS_DROPS_PER_WIN as f32 * glass_density).round() as usize,
            max_spray: (MAX_SPRAY_PER_WIN as f32 * glass_density).round() as usize,
            max_beads: (MAX_BEADS_PER_WIN as f32 * glass_density).round() as usize,
            max_film: (MAX_FILM_PER_WIN as f32 * glass_density).round() as usize,
            max_hanging: (MAX_HANGING_PER_WIN as f32 * glass_density).round() as usize,
        };

        let use_window_surface = matches!(
            rain_cfg.drop_surface,
            RainDropSurface::Windows | RainDropSurface::Both
        );
        let use_screen_surface = matches!(
            rain_cfg.drop_surface,
            RainDropSurface::Screen | RainDropSurface::Both
        );
        if self.last_drop_surface != rain_cfg.drop_surface {
            if !use_screen_surface {
                self.screen_glass.clear_all();
            }
            if !use_window_surface {
                self.windows.clear();
            }
            self.last_drop_surface = rain_cfg.drop_surface;
        }

        // Density is derived from monitor area, never from the snow preset.
        let target_streaks = if rain_cfg.intensity <= 0.001 || rain_cfg.opacity <= 0.001 {
            0
        } else {
            let area_factor = (mon_w * mon_h / (1920.0 * 1080.0)).clamp(0.35, 4.0);
            let base = 400.0 * area_factor;
            (base * rain_cfg.intensity).round().clamp(1.0, 3200.0) as usize
        };

        // Adjust streak pool size (detached heavy drops live in `self.falling_drops`, never here).
        while self.streaks.len() < target_streaks {
            let depth = self.rng.range(0.35, 1.0);
            let base_fall_speed = self.rng.range(760.0, 1180.0) * (0.7 + 0.4 * depth);
            let init_vy = (base_fall_speed + wind_logical.y * (0.75 + 0.45 * depth))
                .clamp(260.0, 1950.0);
            self.streaks.push(Streak {
                pos: Vec2::new(
                    self.rng.range(-40.0, mon_w + 40.0),
                    self.rng.range(-40.0, mon_h),
                ),
                vel: Vec2::new(wind_logical.x * (0.6 + 0.5 * depth), init_vy),
                depth,
                base_fall_speed,
            });
        }
        if self.streaks.len() > target_streaks {
            self.streaks.truncate(target_streaks);
        }

        // Build monitor-local sorted visible windows
        let mut vis_wins: Vec<VisWindow> = raw_windows
            .iter()
            .filter(|w| {
                !w.is_minimized
                    && !w.is_on_other_desktop
                    && w.width > 0
                    && w.height > 0
                    && !is_own_overlay_class(&w.app_class)
            })
            .filter_map(|w| {
                let lx = (w.x - monitor.x) as f32;
                let ly = (w.y - monitor.y) as f32;
                let lw = w.width as f32;
                let lh = w.height as f32;
                if lx + lw <= 0.0 || ly + lh <= 0.0 || lx >= mon_w || ly >= mon_h {
                    return None;
                }
                if w.is_desktop_or_panel {
                    let cw = ((lx + lw).min(mon_w) - lx.max(0.0)).max(0.0);
                    let ch = ((ly + lh).min(mon_h) - ly.max(0.0)).max(0.0);
                    if cw * ch >= mon_w * mon_h * 0.88 {
                        return None;
                    }
                }
                let corner_r = if rounded_corners
                    && !w.is_fullscreen
                    && !w.is_maximized
                    && !w.is_desktop_or_panel
                {
                    corner_radius_cfg.clamp(0.0, (lw * 0.25).min(lh * 0.25))
                } else {
                    0.0
                };
                Some(VisWindow {
                    id: w.id,
                    x: lx,
                    y: ly,
                    w: lw,
                    h: lh,
                    z_order: w.z_order,
                    corner_r,
                    is_panel: w.is_desktop_or_panel,
                })
            })
            .collect();
        vis_wins.sort_by_key(|w| w.z_order);

        let mut any_interactive = false;
        // Rain always needs the lively (>=60 FPS) pace tier; 24-30 FPS reads as judder.
        let mut any_lively = target_streaks > 0
            || !self.splashes.is_empty()
            || !self.crowns.is_empty()
            || !self.falling_drops.is_empty();

        let prev_cursor = self.prev_cursor_logical.unwrap_or(cursor_logical);
        let cursor_moved = (cursor_logical - prev_cursor).length();
        self.prev_cursor_logical = Some(cursor_logical);
        let cursor_speed = cursor_vel_logical.length().max(cursor_moved / dt);
        if cursor_speed > 80.0 {
            any_interactive = true;
        }

        // Remove glass state for windows no longer visible
        let active_ids: Vec<u64> = vis_wins.iter().map(|w| w.id).collect();
        self.windows.retain(|id, _| active_ids.contains(id));

        // Update window glass physics (resize shedding, shake shedding, cursor wiper)
        let mut pending_falling: Vec<FallingDrop> = Vec::new();
        for (wi, win) in vis_wins.iter().enumerate() {
            let state = self.windows.entry(win.id).or_default();
            let cur_pos = Vec2::new(win.x, win.y);
            let cur_size = Vec2::new(win.w, win.h);
            if !state.initialized {
                state.prev_pos = cur_pos;
                state.prev_size = cur_size;
                state.prev_vel = Vec2::ZERO;
                state.initialized = true;
            } else {
                let vel = (cur_pos - state.prev_pos) / dt;
                let acc = (vel - state.prev_vel) / dt;
                let jump = (cur_pos - state.prev_pos).length() > 180.0;
                let prev_size = state.prev_size;
                state.prev_pos = cur_pos;
                state.prev_size = cur_size;
                state.prev_vel = vel;

                if jump {
                    state.clear_all();
                } else {
                    // Handle window shrink / out-of-bounds detachment
                    let height_shrank = cur_size.y < prev_size.y - 4.0;
                    state.drops.retain(|d| {
                        let out_of_bounds = d.local_x < 0.0
                            || d.local_x > win.w
                            || d.local_y < 0.0
                            || d.local_y > win.h;
                        if out_of_bounds {
                            pending_falling.push(FallingDrop {
                                pos: Vec2::new(win.x + d.local_x, win.y + d.local_y),
                                vel: Vec2::new(
                                    wind_logical.x * 0.25 + vel.x * 0.3,
                                    130.0 + d.vel_y * 0.5,
                                ),
                                radius: (d.mass * 0.65).clamp(2.0, 8.0),
                                mass: d.mass,
                                life: 0.0,
                                source_window_id: Some(win.id),
                            });
                            false
                        } else {
                            true
                        }
                    });
                    state.hanging.retain(|h| {
                        if h.local_x < 0.0 || h.local_x > win.w || height_shrank {
                            pending_falling.push(FallingDrop {
                                pos: Vec2::new(win.x + h.local_x, win.y + prev_size.y + 2.0),
                                vel: Vec2::new(
                                    wind_logical.x * 0.25 + vel.x * 0.3,
                                    150.0 + h.mass * 30.0,
                                ),
                                radius: ((2.6 + h.mass * 1.3) * rain_cfg.drop_size)
                                    .clamp(2.2, 8.5),
                                mass: h.mass,
                                life: 0.0,
                                source_window_id: Some(win.id),
                            });
                            false
                        } else {
                            true
                        }
                    });
                    state.spray.retain(|sp| {
                        sp.local_x >= 0.0
                            && sp.local_x <= win.w
                            && sp.local_y >= 0.0
                            && sp.local_y <= win.h
                    });
                    state.beads.retain(|b| {
                        b.local_x >= 0.0
                            && b.local_x <= win.w
                            && b.local_y >= 0.0
                            && b.local_y <= win.h
                    });
                    state.film.retain(|f| {
                        f.local_x >= 0.0
                            && f.local_x <= win.w
                            && f.local_y >= 0.0
                            && f.local_y <= win.h
                    });

                    let shake_metric = (acc.length() / 1600.0) * shake_sensitivity;
                    if shake_metric > 22.0 {
                        // Strong shake flings drops & hanging drops off glass into falling_drops!
                        for d in state.drops.drain(..) {
                            pending_falling.push(FallingDrop {
                                pos: Vec2::new(win.x + d.local_x, win.y + d.local_y),
                                vel: vel * 0.5 + Vec2::new(self.rng.range(-40.0, 40.0), 180.0),
                                radius: (d.mass * 0.65).clamp(2.0, 8.0),
                                mass: d.mass,
                                life: 0.0,
                                source_window_id: Some(win.id),
                            });
                        }
                        for h in state.hanging.drain(..) {
                            pending_falling.push(FallingDrop {
                                pos: Vec2::new(win.x + h.local_x, win.y + win.h + 2.0),
                                vel: vel * 0.5 + Vec2::new(0.0, 140.0),
                                radius: ((2.6 + h.mass * 1.3) * rain_cfg.drop_size)
                                    .clamp(2.2, 8.5),
                                mass: h.mass,
                                life: 0.0,
                                source_window_id: Some(win.id),
                            });
                        }
                        any_interactive = true;
                    }
                }
            }

            // Cursor wiper across window glass
            if rain_cfg.cursor_wiper_enabled && !win.is_panel && cursor_speed > 65.0 {
                let meta = GlassSurfaceMeta {
                    window_id: Some(win.id),
                    hash_seed: win.id,
                    x: win.x,
                    y: win.y,
                    w: win.w,
                    h: win.h,
                    corner_r: win.corner_r,
                    allow_hanging: true,
                    z_rank: (wi as u32) + 1,
                };
                apply_cursor_wiper(
                    state,
                    &meta,
                    cursor_logical,
                    prev_cursor,
                    cursor_vel_logical,
                    wind_logical,
                    rain_cfg.drop_size,
                    caps.max_beads,
                    &mut self.rng,
                    &mut pending_falling,
                );
            }
        }

        // Maintain virtual screen glass bounds + cursor wiper
        let screen_meta = GlassSurfaceMeta {
            window_id: None,
            hash_seed: 0x5C8E_E400u64 ^ (monitor.id << 1),
            x: 0.0,
            y: 0.0,
            w: mon_w,
            h: mon_h,
            corner_r: 0.0,
            allow_hanging: false,
            z_rank: SCREEN_GLASS_Z_RANK,
        };
        if !self.screen_glass.initialized {
            self.screen_glass.prev_pos = Vec2::ZERO;
            self.screen_glass.prev_size = Vec2::new(mon_w, mon_h);
            self.screen_glass.initialized = true;
        } else if (self.screen_glass.prev_size - Vec2::new(mon_w, mon_h)).length_squared() > 0.25 {
            self.screen_glass.prev_size = Vec2::new(mon_w, mon_h);
            self.screen_glass
                .drops
                .retain(|d| d.local_x >= 0.0 && d.local_x <= mon_w && d.local_y >= 0.0 && d.local_y <= mon_h);
            self.screen_glass
                .spray
                .retain(|s| s.local_x >= 0.0 && s.local_x <= mon_w && s.local_y >= 0.0 && s.local_y <= mon_h);
            self.screen_glass
                .beads
                .retain(|b| b.local_x >= 0.0 && b.local_x <= mon_w && b.local_y >= 0.0 && b.local_y <= mon_h);
            self.screen_glass
                .film
                .retain(|f| f.local_x >= 0.0 && f.local_x <= mon_w && f.local_y >= 0.0 && f.local_y <= mon_h);
        }
        if rain_cfg.cursor_wiper_enabled && cursor_speed > 65.0 && !self.screen_glass.is_empty() {
            apply_cursor_wiper(
                &mut self.screen_glass,
                &screen_meta,
                cursor_logical,
                prev_cursor,
                cursor_vel_logical,
                wind_logical,
                rain_cfg.drop_size,
                caps.max_beads,
                &mut self.rng,
                &mut pending_falling,
            );
        }

        for fd in pending_falling {
            self.push_falling_drop(fd);
        }

        // Inject external droplets (from CondensationSim or IciclesSim)
        if !external_drops.is_empty() {
            let max_mass = LARGEST_DROP * rain_cfg.drop_size;
            let ext_cap = caps.max_drops.max(12);
            for ext in external_drops {
                let target_win = ext.window_id.and_then(|wid| {
                    if !use_window_surface {
                        return None;
                    }
                    vis_wins.iter().find(|w| w.id == wid && !w.is_panel)
                });
                let mass = (ext.radius * 1.45).clamp(2.8 * rain_cfg.drop_size, max_mass);
                if let Some(w) = target_win {
                    let lx = (ext.pos_logical.x - w.x).clamp(4.0, (w.w - 4.0).max(4.0));
                    let ly = (ext.pos_logical.y - w.y).clamp(4.0, (w.h - 4.0).max(4.0));
                    let state = self.windows.entry(w.id).or_default();
                    inject_external_drop(
                        state,
                        lx,
                        ly,
                        mass,
                        rain_cfg.drop_size,
                        max_mass,
                        ext_cap,
                        &mut self.rng,
                    );
                } else {
                    let lx = ext.pos_logical.x.clamp(4.0, (mon_w - 4.0).max(4.0));
                    let ly = ext.pos_logical.y.clamp(4.0, (mon_h - 4.0).max(4.0));
                    inject_external_drop(
                        &mut self.screen_glass,
                        lx,
                        ly,
                        mass,
                        rain_cfg.drop_size,
                        max_mass,
                        ext_cap,
                        &mut self.rng,
                    );
                }
            }
        }

        // Advance falling rain streaks & handle top-edge / floor collisions
        let mut new_splashes = Vec::new();
        let mut new_crowns = Vec::new();
        let wrap_span = mon_w + 80.0;
        for s in &mut self.streaks {
            let (squall_vx, squall_vy) = squall_wave_components(
                s.pos.x,
                s.depth,
                time,
                wind_logical.x,
                weather_gust,
                rain_cfg.gustiness,
            );
            let target_vx = wind_logical.x * (0.6 + 0.5 * s.depth) + squall_vx;
            let target_vy = (s.base_fall_speed
                + wind_logical.y * (0.75 + 0.45 * s.depth)
                + squall_vy)
                .clamp(260.0, 1950.0);
            s.vel.x += (target_vx - s.vel.x) * (dt * 6.0).min(1.0);
            s.vel.y += (target_vy - s.vel.y) * (dt * 5.0).min(1.0);

            if let Some((gx, gdir)) = blow_gust
                && (s.pos.x - gx).abs() < 220.0
            {
                s.vel.x += gdir * 900.0 * dt;
            }

            // Gentle local vortex deflection from fast cursor motion
            if cursor_speed > CURSOR_VORTEX_SPEED_MIN {
                let to_streak = s.pos - cursor_logical;
                let dist_sq = to_streak.length_squared();
                if dist_sq < CURSOR_VORTEX_RADIUS * CURSOR_VORTEX_RADIUS && dist_sq > 1.0 {
                    let dist = dist_sq.sqrt();
                    let falloff = 1.0 - dist / CURSOR_VORTEX_RADIUS;
                    let radial = to_streak / dist;
                    let tangent = Vec2::new(-radial.y, radial.x);
                    let swirl_sign = if cursor_vel_logical.x >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                    let strength = ((cursor_speed - CURSOR_VORTEX_SPEED_MIN) / 600.0)
                        .clamp(0.0, 1.5)
                        * falloff
                        * falloff;
                    let impulse = (radial * 240.0
                        + tangent * (180.0 * swirl_sign)
                        + cursor_vel_logical * 0.18)
                        * strength;
                    s.vel += impulse * dt * 8.0;
                    s.vel.y = s.vel.y.max(220.0);
                }
            }

            let mut prev_pos = s.pos;
            s.pos += s.vel * dt;

            // Wrap horizontally and shift `prev_pos.x` identically to prevent false intersections.
            if s.pos.x < -40.0 {
                s.pos.x += wrap_span;
                prev_pos.x += wrap_span;
            } else if s.pos.x > mon_w + 40.0 {
                s.pos.x -= wrap_span;
                prev_pos.x -= wrap_span;
            }

            // Check window top edge hit (highest Z-order first). Windows flush with the top
            // bezel still receive splash/droplet effects; their streaks are not respawned but
            // keep falling through.
            let mut hit_win: Option<(usize, bool)> = None;
            if s.vel.y > 0.0 && s.depth > 0.62 {
                for (wi, w) in vis_wins.iter().enumerate().rev() {
                    if s.pos.x >= w.x && s.pos.x <= w.x + w.w {
                        let edge_y = w.y + corner_drop(s.pos.x - w.x, w.w, w.corner_r);
                        if prev_pos.y <= edge_y && s.pos.y >= edge_y {
                            let flush_top = w.y <= 4.0;
                            let occluded = vis_wins[wi + 1..].iter().any(|upper| {
                                s.pos.x >= upper.x
                                    && s.pos.x <= upper.x + upper.w
                                    && edge_y >= upper.y
                                    && edge_y <= upper.y + upper.h
                            });
                            if !occluded {
                                hit_win = Some((wi, flush_top));
                            }
                            break;
                        }
                    }
                }
            }

            if let Some((wi, flush_top)) = hit_win {
                let w = &vis_wins[wi];
                let local_x = (s.pos.x - w.x).clamp(2.0, (w.w - 2.0).max(2.0));
                let hit_y = w.y + corner_drop(local_x, w.w, w.corner_r);

                if rain_cfg.splashes_enabled && new_splashes.len() < 48 {
                    let count = 1 + (self.rng.next_u32() % 2) as usize;
                    for _ in 0..count {
                        new_splashes.push(Splash {
                            pos: Vec2::new(s.pos.x, hit_y),
                            vel: Vec2::new(
                                self.rng.range(-120.0, 120.0) + s.vel.x * 0.15,
                                -self.rng.range(90.0, 220.0),
                            ),
                            life: 0.0,
                            max_life: self.rng.range(0.16, 0.30),
                            size: self.rng.range(1.4, 2.4) * rain_cfg.drop_size,
                        });
                    }
                    if s.depth > 0.72 && new_crowns.len() < 18 {
                        new_crowns.push(ImpactCrown {
                            pos: Vec2::new(s.pos.x, hit_y),
                            radius: self.rng.range(5.0, 8.5) * rain_cfg.drop_size,
                            life: 0.0,
                            max_life: CROWN_DURATION_SECS,
                        });
                    }
                }

                if rain_cfg.glass_drops_enabled
                    && use_window_surface
                    && !w.is_panel
                    && w.w > 24.0
                    && w.h > 24.0
                    && local_x >= 6.0
                    && local_x <= w.w - 6.0
                    && let Some(gw) = self.windows.get_mut(&w.id)
                {
                    let start_y = corner_drop(local_x, w.w, w.corner_r) + 3.0;
                    let near_top_drop = gw
                        .drops
                        .iter()
                        .any(|d| d.local_y < 26.0 && (d.local_x - local_x).abs() < 22.0);
                    if self.rng.f32() < (RUN_SHARE * glass_density).min(0.5)
                        && gw.drops.len() < caps.max_drops
                        && !near_top_drop
                    {
                        let mass = self.rng.range(3.8, 7.2) * rain_cfg.drop_size;
                        let slip_threshold = make_slip_threshold(&mut self.rng, rain_cfg.drop_size);
                        let pinned = mass < slip_threshold;
                        gw.drops.push(GlassDrop {
                            local_x,
                            local_y: start_y,
                            mass,
                            slip_threshold,
                            pinned,
                            vel_y: if pinned {
                                0.0
                            } else {
                                self.rng.range(28.0, 56.0)
                            },
                            steer_x: 0.0,
                            stall_timer: 0.0,
                            bulge: 0.0,
                            jiggle: 0.0,
                            last_bead_y: start_y,
                            last_film_y: start_y,
                            checked_cell_y: -1,
                        });
                    } else if gw.spray.len() < caps.max_spray {
                        let depth_y =
                            4.0 + (-self.rng.f32().max(1e-4).ln() * SPRAY_REACH).min(MAX_SPRAY_DEPTH);
                        let sy = corner_drop(local_x, w.w, w.corner_r) + depth_y;
                        if sy < w.h - 6.0 {
                            let merged = gw.spray.iter_mut().find(|sp| {
                                (sp.local_x - local_x).abs() < 12.0 && (sp.local_y - sy).abs() < 12.0
                            });
                            if let Some(sp) = merged {
                                sp.radius = (sp.radius + 0.3).min(2.7 * rain_cfg.drop_size);
                                sp.life = 9.0;
                            } else {
                                gw.spray.push(Droplet {
                                    local_x,
                                    local_y: sy,
                                    radius: self.rng.range(1.6, 2.5) * rain_cfg.drop_size,
                                    life: self.rng.range(6.0, 11.0),
                                });
                            }
                        }
                    }
                }

                if !flush_top {
                    s.pos = Vec2::new(
                        self.rng.range(-40.0, mon_w + 40.0),
                        -self.rng.range(10.0, 90.0),
                    );
                }
                continue;
            }

            // Screen bottom hit -> always splash + occasional impact crown
            if s.pos.y >= mon_h {
                if rain_cfg.splashes_enabled && s.depth > 0.45 && new_splashes.len() < 48 {
                    let count = 1 + (self.rng.next_u32() % 2) as usize;
                    for _ in 0..count {
                        new_splashes.push(Splash {
                            pos: Vec2::new(s.pos.x, mon_h - 1.5),
                            vel: Vec2::new(
                                self.rng.range(-130.0, 130.0) + s.vel.x * 0.15,
                                -self.rng.range(100.0, 240.0),
                            ),
                            life: 0.0,
                            max_life: self.rng.range(0.18, 0.34),
                            size: self.rng.range(1.4, 2.4) * rain_cfg.drop_size,
                        });
                    }
                    if s.depth > 0.72 && new_crowns.len() < 18 {
                        new_crowns.push(ImpactCrown {
                            pos: Vec2::new(s.pos.x, mon_h - 1.0),
                            radius: self.rng.range(5.5, 9.0) * rain_cfg.drop_size,
                            life: 0.0,
                            max_life: CROWN_DURATION_SECS,
                        });
                    }
                }
                s.pos = Vec2::new(
                    self.rng.range(-40.0, mon_w + 40.0),
                    -self.rng.range(10.0, 90.0),
                );
            }
        }

        // Advance dedicated FallingDrop pool (detached hanging/shaken/resized drops)
        let mut falling_i = 0;
        while falling_i < self.falling_drops.len() {
            let mut remove = false;
            let fd = &mut self.falling_drops[falling_i];
            fd.life += dt;
            if fd.life > 6.0 {
                remove = true;
            } else {
                let (squall_vx, _) = squall_wave_components(
                    fd.pos.x,
                    0.95,
                    time,
                    wind_logical.x,
                    weather_gust,
                    rain_cfg.gustiness,
                );
                let target_vx = wind_logical.x * 0.55 + squall_vx * 0.4;
                fd.vel.x += (target_vx - fd.vel.x) * (dt * 2.5).min(1.0);
                fd.vel.y = (fd.vel.y + (RAIN_GRAVITY + wind_logical.y * 0.85) * dt)
                    .clamp(40.0, 1400.0);
                if let Some((gx, gdir)) = blow_gust
                    && (fd.pos.x - gx).abs() < 220.0
                {
                    fd.vel.x += gdir * 650.0 * dt;
                }

                let prev_pos = fd.pos;
                fd.pos += fd.vel * dt;

                // Check visible top edges of lower windows
                let mut hit_win_idx: Option<(usize, f32)> = None;
                if fd.vel.y > 0.0 {
                    for (wi, w) in vis_wins.iter().enumerate().rev() {
                        if fd.source_window_id == Some(w.id) {
                            continue;
                        }
                        if fd.pos.x >= w.x && fd.pos.x <= w.x + w.w {
                            let edge_y = w.y + corner_drop(fd.pos.x - w.x, w.w, w.corner_r);
                            if prev_pos.y <= edge_y && fd.pos.y >= edge_y {
                                let occluded = vis_wins[wi + 1..].iter().any(|upper| {
                                    fd.pos.x >= upper.x
                                        && fd.pos.x <= upper.x + upper.w
                                        && edge_y >= upper.y
                                        && edge_y <= upper.y + upper.h
                                });
                                if !occluded {
                                    hit_win_idx = Some((wi, edge_y));
                                }
                                break;
                            }
                        }
                    }
                }

                if let Some((wi, hit_y)) = hit_win_idx {
                    let w = &vis_wins[wi];
                    let hit_x = fd.pos.x;
                    let fd_radius = fd.radius;
                    let fd_mass = fd.mass;
                    let fd_vx = fd.vel.x;

                    if rain_cfg.splashes_enabled {
                        let count = 2 + (self.rng.next_u32() % 3) as usize;
                        for _ in 0..count {
                            new_splashes.push(Splash {
                                pos: Vec2::new(hit_x, hit_y),
                                vel: Vec2::new(
                                    self.rng.range(-150.0, 150.0) + fd_vx * 0.2,
                                    -self.rng.range(110.0, 250.0),
                                ),
                                life: 0.0,
                                max_life: self.rng.range(0.18, 0.34),
                                size: self.rng.range(1.6, 2.8) * rain_cfg.drop_size,
                            });
                        }
                        new_crowns.push(ImpactCrown {
                            pos: Vec2::new(hit_x, hit_y),
                            radius: (fd_radius * 2.4).clamp(6.0, 18.0),
                            life: 0.0,
                            max_life: CROWN_DURATION_SECS,
                        });
                    }

                    // Spawn a new GlassDrop or spray onto the struck window
                    if rain_cfg.glass_drops_enabled
                        && use_window_surface
                        && !w.is_panel
                        && w.w > 24.0
                        && w.h > 24.0
                        && let Some(gw) = self.windows.get_mut(&w.id)
                    {
                        let local_x = (hit_x - w.x).clamp(6.0, (w.w - 6.0).max(6.0));
                        let start_y = corner_drop(local_x, w.w, w.corner_r) + 3.5;
                        let max_mass = LARGEST_DROP * rain_cfg.drop_size;
                        if gw.drops.len() < caps.max_drops.max(4) {
                            let mass = (fd_mass * 1.15).clamp(4.0 * rain_cfg.drop_size, max_mass);
                            let slip_threshold =
                                make_slip_threshold(&mut self.rng, rain_cfg.drop_size);
                            let pinned = mass < slip_threshold;
                            gw.drops.push(GlassDrop {
                                local_x,
                                local_y: start_y,
                                mass,
                                slip_threshold,
                                pinned,
                                vel_y: if pinned { 0.0 } else { 42.0 },
                                steer_x: 0.0,
                                stall_timer: 0.0,
                                bulge: 0.0,
                                jiggle: 0.85,
                                last_bead_y: start_y,
                                last_film_y: start_y,
                                checked_cell_y: -1,
                            });
                        } else if gw.spray.len() < caps.max_spray {
                            gw.spray.push(Droplet {
                                local_x,
                                local_y: (start_y + 6.0).min(w.h - 4.0),
                                radius: (2.2 * rain_cfg.drop_size).min(3.5),
                                life: 8.5,
                            });
                        }
                    }
                    remove = true;
                } else if fd.pos.y >= mon_h {
                    let hit_x = fd.pos.x;
                    let fd_radius = fd.radius;
                    let fd_vx = fd.vel.x;
                    if rain_cfg.splashes_enabled {
                        let count = 2 + (self.rng.next_u32() % 3) as usize;
                        for _ in 0..count {
                            new_splashes.push(Splash {
                                pos: Vec2::new(hit_x, mon_h - 1.5),
                                vel: Vec2::new(
                                    self.rng.range(-160.0, 160.0) + fd_vx * 0.2,
                                    -self.rng.range(120.0, 260.0),
                                ),
                                life: 0.0,
                                max_life: self.rng.range(0.18, 0.36),
                                size: self.rng.range(1.6, 2.8) * rain_cfg.drop_size,
                            });
                        }
                        new_crowns.push(ImpactCrown {
                            pos: Vec2::new(hit_x, mon_h - 1.0),
                            radius: (fd_radius * 2.6).clamp(7.0, 20.0),
                            life: 0.0,
                            max_life: CROWN_DURATION_SECS,
                        });
                    }
                    remove = true;
                } else if fd.pos.x < -80.0 || fd.pos.x > mon_w + 80.0 {
                    remove = true;
                }
            }

            if remove {
                self.falling_drops.swap_remove(falling_i);
            } else {
                falling_i += 1;
            }
        }

        self.splashes.extend(new_splashes);
        if self.splashes.len() > 600 {
            let excess = self.splashes.len() - 600;
            self.splashes.drain(0..excess);
        }
        self.crowns.extend(new_crowns);
        if self.crowns.len() > MAX_IMPACT_CROWNS {
            let excess = self.crowns.len() - MAX_IMPACT_CROWNS;
            self.crowns.drain(0..excess);
        }

        // Advance ballistic splashes
        self.splashes.retain_mut(|sp| {
            sp.life += dt;
            if sp.life >= sp.max_life {
                return false;
            }
            sp.vel.y += RAIN_GRAVITY * dt;
            sp.pos += sp.vel * dt;
            sp.pos.y <= mon_h + 6.0
        });

        // Advance impact crowns
        self.crowns.retain_mut(|c| {
            c.life += dt;
            c.life < c.max_life
        });

        // Advance window glass drops, beads, film, and hanging drops
        let mut newly_detached: Vec<FallingDrop> = Vec::new();
        let mut wipe_trails: Vec<DropWipeSegment> = Vec::new();
        let rain_active = rain_cfg.intensity > 0.001;

        if rain_cfg.glass_drops_enabled {
            if use_window_surface {
                for (wi, w) in vis_wins.iter().enumerate() {
                    if w.is_panel {
                        continue;
                    }
                    let Some(gw) = self.windows.get_mut(&w.id) else {
                        continue;
                    };
                    let area_scale = (w.w * w.h / (1920.0 * 1080.0)).clamp(0.35, 2.5);
                    let intensity_scale = rain_cfg.intensity.clamp(0.0, 2.5);
                    let face_drop_prob =
                        (4.2 * glass_density * intensity_scale * area_scale * dt).min(0.30);
                    let face_spray_prob =
                        (9.0 * glass_density * intensity_scale * area_scale * dt).min(0.50);

                    // Seed natural sparse raindrops onto windows flush against top bezel (`w.y <= 4.0`),
                    // or softly onto any large glass pane without creating top-edge pileups.
                    if rain_active
                        && w.w > 72.0
                        && w.h > 96.0
                        && (w.y <= 4.0 || self.rng.f32() < 0.35)
                    {
                        let seed_face_drop = self.rng.f32() < face_drop_prob;
                        let seed_face_spray = !seed_face_drop && self.rng.f32() < face_spray_prob;
                        if (seed_face_drop && gw.drops.len() < caps.max_drops)
                            || (seed_face_spray && gw.spray.len() < caps.max_spray)
                        {
                            let fx = self.rng.range(14.0, (w.w - 14.0).max(15.0));
                            let fy = self.rng.range(18.0, (w.h * 0.72).max(20.0));
                            let wx = w.x + fx;
                            let wy = w.y + fy;
                            let face_occluded = vis_wins[wi + 1..].iter().any(|upper| {
                                wx >= upper.x
                                    && wx <= upper.x + upper.w
                                    && wy >= upper.y
                                    && wy <= upper.y + upper.h
                            });
                            if !face_occluded {
                                if seed_face_drop
                                    && !gw.drops.iter().any(|d| {
                                        (d.local_x - fx).abs() < 26.0
                                            && (d.local_y - fy).abs() < 26.0
                                    })
                                {
                                    let mass = self.rng.range(3.8, 7.2) * rain_cfg.drop_size;
                                    let slip_threshold =
                                        make_slip_threshold(&mut self.rng, rain_cfg.drop_size);
                                    let pinned = mass < slip_threshold;
                                    gw.drops.push(GlassDrop {
                                        local_x: fx,
                                        local_y: fy,
                                        mass,
                                        slip_threshold,
                                        pinned,
                                        vel_y: if pinned {
                                            0.0
                                        } else {
                                            self.rng.range(26.0, 52.0)
                                        },
                                        steer_x: 0.0,
                                        stall_timer: 0.0,
                                        bulge: 0.0,
                                        jiggle: 0.0,
                                        last_bead_y: fy,
                                        last_film_y: fy,
                                        checked_cell_y: -1,
                                    });
                                } else if seed_face_spray
                                    && !gw.spray.iter().any(|sp| {
                                        (sp.local_x - fx).abs() < 16.0
                                            && (sp.local_y - fy).abs() < 16.0
                                    })
                                {
                                    gw.spray.push(Droplet {
                                        local_x: fx,
                                        local_y: fy,
                                        radius: self.rng.range(1.6, 2.5) * rain_cfg.drop_size,
                                        life: self.rng.range(6.0, 10.0),
                                    });
                                }
                            }
                        }
                    }

                    let meta = GlassSurfaceMeta {
                        window_id: Some(w.id),
                        hash_seed: w.id,
                        x: w.x,
                        y: w.y,
                        w: w.w,
                        h: w.h,
                        corner_r: w.corner_r,
                        allow_hanging: w.y + w.h < mon_h - 4.0,
                        z_rank: (wi as u32) + 1,
                    };
                    step_glass_surface(
                        gw,
                        &meta,
                        dt,
                        rain_cfg,
                        wind_logical,
                        caps,
                        rain_active,
                        &mut self.rng,
                        &mut newly_detached,
                        &mut wipe_trails,
                    );

                    if !gw.drops.is_empty() || !gw.hanging.is_empty() {
                        any_lively = true;
                    }
                }
            }

            // Virtual full-screen glass layer (`RainDropSurface::Screen` / `Both`, or external drips)
            if use_screen_surface && rain_active && mon_w > 64.0 && mon_h > 64.0 {
                let surface_scale = if rain_cfg.drop_surface == RainDropSurface::Both {
                    0.55
                } else {
                    1.0
                };
                let area_scale = (mon_w * mon_h / (1920.0 * 1080.0)).clamp(0.35, 3.0);
                let intensity_scale = rain_cfg.intensity.clamp(0.15, 2.5);
                let drop_prob = (6.8 * glass_density * intensity_scale * area_scale * surface_scale * dt)
                    .min(0.45);
                let spray_prob = (14.0 * glass_density * intensity_scale * area_scale * surface_scale * dt)
                    .min(0.65);

                if self.rng.f32() < drop_prob && self.screen_glass.drops.len() < caps.max_drops {
                    let fx = self.rng.range(14.0, (mon_w - 14.0).max(15.0));
                    let fy = self.rng.range(14.0, (mon_h * 0.80).max(16.0));
                    if !self
                        .screen_glass
                        .drops
                        .iter()
                        .any(|d| (d.local_x - fx).abs() < 26.0 && (d.local_y - fy).abs() < 26.0)
                    {
                        let mass = self.rng.range(3.8, 7.4) * rain_cfg.drop_size;
                        let slip_threshold =
                            make_slip_threshold(&mut self.rng, rain_cfg.drop_size);
                        let pinned = mass < slip_threshold;
                        self.screen_glass.drops.push(GlassDrop {
                            local_x: fx,
                            local_y: fy,
                            mass,
                            slip_threshold,
                            pinned,
                            vel_y: if pinned {
                                0.0
                            } else {
                                self.rng.range(26.0, 56.0)
                            },
                            steer_x: 0.0,
                            stall_timer: 0.0,
                            bulge: 0.0,
                            jiggle: 0.0,
                            last_bead_y: fy,
                            last_film_y: fy,
                            checked_cell_y: -1,
                        });
                    }
                } else if self.rng.f32() < spray_prob
                    && self.screen_glass.spray.len() < caps.max_spray
                {
                    let fx = self.rng.range(12.0, (mon_w - 12.0).max(13.0));
                    let fy = self.rng.range(12.0, (mon_h - 12.0).max(13.0));
                    if !self
                        .screen_glass
                        .spray
                        .iter()
                        .any(|sp| (sp.local_x - fx).abs() < 16.0 && (sp.local_y - fy).abs() < 16.0)
                    {
                        self.screen_glass.spray.push(Droplet {
                            local_x: fx,
                            local_y: fy,
                            radius: self.rng.range(1.6, 2.6) * rain_cfg.drop_size,
                            life: self.rng.range(6.0, 11.0),
                        });
                    }
                }
            }

            if !self.screen_glass.is_empty() {
                step_glass_surface(
                    &mut self.screen_glass,
                    &screen_meta,
                    dt,
                    rain_cfg,
                    wind_logical,
                    caps,
                    use_screen_surface && rain_active,
                    &mut self.rng,
                    &mut newly_detached,
                    &mut wipe_trails,
                );
                if !self.screen_glass.drops.is_empty() {
                    any_lively = true;
                }
            }
        }

        for fd in newly_detached {
            self.push_falling_drop(fd);
        }

        let active_falling_drops = self.falling_drops.len();
        let has_active_falling_drops = active_falling_drops > 0;
        if has_active_falling_drops {
            any_interactive = true;
            any_lively = true;
        }

        // Emit GPU instances in physical pixels
        let mut streaks_out = Vec::with_capacity(
            self.streaks.len()
                + self.splashes.len()
                + self.falling_drops.len()
                + self.crowns.len(),
        );
        let opacity = rain_cfg.opacity.clamp(0.0, 1.0);
        if opacity > 0.005 {
            for s in &self.streaks {
                let speed = s.vel.length();
                let len = (speed * 0.034).clamp(14.0, 44.0) * rain_cfg.drop_size * scale;
                let thick = (0.9 + s.depth * 0.7) * rain_cfg.drop_size * scale;
                streaks_out.push(GpuRainStreak {
                    pos: [s.pos.x * scale, s.pos.y * scale],
                    vel: [s.vel.x * scale, s.vel.y * scale],
                    length_px: len,
                    thickness_px: thick,
                    alpha: (0.14 + s.depth * 0.22) * opacity,
                    kind: 0,
                });
            }
            for sp in &self.splashes {
                let fade = 1.0 - (sp.life / sp.max_life).clamp(0.0, 1.0);
                let speed = sp.vel.length();
                let stretch = 1.25 + (speed / 210.0).clamp(0.0, 2.1);
                streaks_out.push(GpuRainStreak {
                    pos: [sp.pos.x * scale, sp.pos.y * scale],
                    vel: [sp.vel.x * scale, sp.vel.y * scale],
                    length_px: sp.size * stretch * scale,
                    thickness_px: sp.size * scale,
                    alpha: fade * 0.52 * opacity,
                    kind: 1,
                });
            }
            for fd in &self.falling_drops {
                let speed = fd.vel.length();
                let stretch = 1.35 + (speed / 700.0).clamp(0.0, 1.45);
                let diam = (fd.radius * 2.0 * scale).max(3.0 * scale);
                streaks_out.push(GpuRainStreak {
                    pos: [fd.pos.x * scale, fd.pos.y * scale],
                    vel: [fd.vel.x * scale, fd.vel.y * scale],
                    length_px: diam * stretch,
                    thickness_px: diam,
                    alpha: (0.76 * opacity).clamp(0.0, 0.95),
                    kind: 2,
                });
            }
            for c in &self.crowns {
                let progress = (c.life / c.max_life).clamp(0.0, 1.0);
                let fade = (1.0 - progress).powf(0.8);
                streaks_out.push(GpuRainStreak {
                    pos: [c.pos.x * scale, c.pos.y * scale],
                    vel: [progress, 0.0],
                    length_px: c.radius * 0.95 * scale,
                    thickness_px: c.radius * 2.0 * scale,
                    alpha: fade * 0.58 * opacity,
                    kind: 3,
                });
            }
        }

        let mut blobs_out = Vec::new();
        if rain_cfg.glass_drops_enabled && opacity > 0.005 {
            if use_window_surface {
                for (wi, w) in vis_wins.iter().enumerate() {
                    if w.is_panel {
                        continue;
                    }
                    let Some(gw) = self.windows.get(&w.id) else {
                        continue;
                    };
                    let upper_wins = &vis_wins[wi + 1..];
                    let meta = GlassSurfaceMeta {
                        window_id: Some(w.id),
                        hash_seed: w.id,
                        x: w.x,
                        y: w.y,
                        w: w.w,
                        h: w.h,
                        corner_r: w.corner_r,
                        allow_hanging: true,
                        z_rank: (wi as u32) + 1,
                    };
                    emit_glass_blobs(
                        gw,
                        &meta,
                        upper_wins,
                        mon_h,
                        scale,
                        rain_cfg.drop_size,
                        &mut blobs_out,
                    );
                }
            }
            if !self.screen_glass.is_empty() {
                emit_glass_blobs(
                    &self.screen_glass,
                    &screen_meta,
                    &[],
                    mon_h,
                    scale,
                    rain_cfg.drop_size,
                    &mut blobs_out,
                );
            }
        }

        let has_glass_drops = !blobs_out.is_empty();
        RainOutput {
            streaks: streaks_out,
            glass_blobs: blobs_out,
            wipe_trails,
            has_glass_drops,
            active_falling_drops,
            has_active_falling_drops,
            any_lively,
            any_interactive,
        }
    }

    fn push_falling_drop(&mut self, drop: FallingDrop) {
        if self.falling_drops.len() >= MAX_FALLING_DROPS {
            self.falling_drops.remove(0);
        }
        self.falling_drops.push(drop);
    }
}

#[allow(clippy::too_many_arguments)]
fn inject_external_drop(
    state: &mut WindowGlassState,
    lx: f32,
    ly: f32,
    mass: f32,
    drop_size: f32,
    max_mass: f32,
    cap: usize,
    rng: &mut Rng,
) {
    if let Some(existing) = state.drops.iter_mut().find(|d| {
        let dx = d.local_x - lx;
        let dy = d.local_y - ly;
        dx * dx + dy * dy < 16.0 * 16.0
    }) {
        let new_mass = (existing.mass.powi(3) + mass.powi(3)).cbrt().min(max_mass);
        existing.mass = new_mass;
        existing.jiggle = 0.85;
        if new_mass >= existing.slip_threshold {
            existing.pinned = false;
            existing.vel_y = existing.vel_y.max(48.0);
        }
        return;
    }

    if state.drops.len() < cap {
        let slip_threshold = make_slip_threshold(rng, drop_size);
        let pinned = mass < slip_threshold;
        state.drops.push(GlassDrop {
            local_x: lx,
            local_y: ly,
            mass,
            slip_threshold,
            pinned,
            vel_y: if pinned { 0.0 } else { 42.0 },
            steer_x: 0.0,
            stall_timer: 0.0,
            bulge: 0.0,
            jiggle: 0.5,
            last_bead_y: ly,
            last_film_y: ly,
            checked_cell_y: -1,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_cursor_wiper(
    state: &mut WindowGlassState,
    meta: &GlassSurfaceMeta,
    cursor_logical: Vec2,
    prev_cursor: Vec2,
    cursor_vel_logical: Vec2,
    wind_logical: Vec2,
    drop_size: f32,
    max_beads: usize,
    rng: &mut Rng,
    falling_out: &mut Vec<FallingDrop>,
) {
    if cursor_logical.x < meta.x - 16.0
        || cursor_logical.x > meta.x + meta.w + 16.0
        || cursor_logical.y < meta.y - 16.0
        || cursor_logical.y > meta.y + meta.h + 18.0
    {
        return;
    }

    let wiper_r = 26.0;
    let local_c = Vec2::new(cursor_logical.x - meta.x, cursor_logical.y - meta.y);
    let local_p = Vec2::new(prev_cursor.x - meta.x, prev_cursor.y - meta.y);
    let seg = local_c - local_p;
    let seg_len_sq = seg.length_squared().max(0.01);

    state.spray.retain(|sp| {
        let t = ((Vec2::new(sp.local_x, sp.local_y) - local_p).dot(seg) / seg_len_sq)
            .clamp(0.0, 1.0);
        (Vec2::new(sp.local_x, sp.local_y) - (local_p + seg * t)).length() > wiper_r
    });
    state.film.retain(|f| {
        let t = ((Vec2::new(f.local_x, f.local_y) - local_p).dot(seg) / seg_len_sq)
            .clamp(0.0, 1.0);
        (Vec2::new(f.local_x, f.local_y) - (local_p + seg * t)).length() > wiper_r
    });
    state.beads.retain(|b| {
        let t = ((Vec2::new(b.local_x, b.local_y) - local_p).dot(seg) / seg_len_sq)
            .clamp(0.0, 1.0);
        (Vec2::new(b.local_x, b.local_y) - (local_p + seg * t)).length() > wiper_r
    });

    // Smear large running drops into beads along cursor path
    let mut smeared_beads = Vec::new();
    let dir = if seg.length_squared() > 0.1 {
        seg.normalize()
    } else {
        Vec2::X
    };
    state.drops.retain(|d| {
        let p = Vec2::new(d.local_x, d.local_y);
        let t = ((p - local_p).dot(seg) / seg_len_sq).clamp(0.0, 1.0);
        if (p - (local_p + seg * t)).length() <= wiper_r {
            for k in 1..=3 {
                let off = dir * (k as f32 * 8.0);
                let nx = (d.local_x + off.x).clamp(2.0, (meta.w - 2.0).max(2.0));
                let ny = (d.local_y + off.y).clamp(2.0, (meta.h - 2.0).max(2.0));
                smeared_beads.push(Bead {
                    local_x: nx,
                    local_y: ny,
                    radius: (2.2 + rng.range(0.0, 0.8)) * drop_size,
                    life: 3.0,
                });
            }
            false
        } else {
            true
        }
    });
    for b in smeared_beads {
        if state.beads.len() < max_beads {
            state.beads.push(b);
        }
    }

    if meta.allow_hanging {
        state.hanging.retain(|h| {
            let p = Vec2::new(h.local_x, meta.h + 2.0);
            let t = ((p - local_p).dot(seg) / seg_len_sq).clamp(0.0, 1.0);
            if (p - (local_p + seg * t)).length() <= wiper_r + 6.0 {
                falling_out.push(FallingDrop {
                    pos: Vec2::new(meta.x + h.local_x, meta.y + meta.h + 3.0),
                    vel: Vec2::new(
                        cursor_vel_logical.x * 0.25 + wind_logical.x * 0.2,
                        180.0 + h.mass * 28.0,
                    ),
                    radius: ((2.6 + h.mass * 1.3) * drop_size).clamp(2.2, 8.5),
                    mass: h.mass,
                    life: 0.0,
                    source_window_id: meta.window_id,
                });
                false
            } else {
                true
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn step_glass_surface(
    gw: &mut WindowGlassState,
    meta: &GlassSurfaceMeta,
    dt: f32,
    rain_cfg: &RainConfig,
    wind_logical: Vec2,
    caps: GlassCaps,
    rain_feeding: bool,
    rng: &mut Rng,
    detached_out: &mut Vec<FallingDrop>,
    wipe_trails: &mut Vec<DropWipeSegment>,
) {
    gw.spray.retain_mut(|d| {
        d.life -= dt;
        d.life > 0.0
    });
    gw.beads.retain_mut(|b| {
        b.life -= dt;
        b.life > 0.0
    });
    gw.film.retain_mut(|f| {
        f.life -= dt;
        f.life > 0.0
    });

    let max_mass = LARGEST_DROP * rain_cfg.drop_size;
    let mut i = 0;
    while i < gw.drops.len() {
        let mut remove = false;
        let d = &mut gw.drops[i];
        let prev_x = d.local_x;
        let prev_y = d.local_y;

        if d.pinned {
            d.vel_y *= (-dt * 10.0).exp();
            d.jiggle = (d.jiggle - dt * 3.5).max(0.0);
            d.bulge = (d.bulge + dt * 0.85).min(0.45);

            // Absorb any spray/beads within immediate contact radius while pinned
            let reach = d.mass * 1.25 + 2.0;
            let drop_x = d.local_x;
            let drop_y = d.local_y;
            let mut gained_mass = 0.0f32;
            gw.spray.retain(|sp| {
                let dx = sp.local_x - drop_x;
                let dy = sp.local_y - drop_y;
                if dx * dx + dy * dy <= reach * reach {
                    gained_mass += sp.radius * 0.28;
                    false
                } else {
                    true
                }
            });
            gw.beads.retain(|b| {
                let dx = b.local_x - drop_x;
                let dy = b.local_y - drop_y;
                if dx * dx + dy * dy <= reach * reach {
                    gained_mass += b.radius * 0.24;
                    false
                } else {
                    true
                }
            });

            if rain_feeding {
                gained_mass += 0.35 * rain_cfg.intensity.clamp(0.1, 1.5) * rain_cfg.drop_size * dt;
            } else {
                d.mass -= 0.18 * dt;
            }
            d.mass = (d.mass + gained_mass).min(max_mass);

            if d.mass < 1.2 * rain_cfg.drop_size {
                remove = true;
            } else if d.mass >= d.slip_threshold {
                // Break free from surface tension with a sudden jerk
                d.pinned = false;
                d.jiggle = 1.0;
                d.bulge = 0.0;
                d.vel_y = (d.vel_y + 52.0).clamp(52.0, 240.0);
                d.last_bead_y = d.local_y;
                d.last_film_y = d.local_y;
            }
        } else if d.stall_timer > 0.0 {
            d.stall_timer -= dt;
            d.bulge = (d.bulge + dt * 3.5).min(1.0);
            if d.stall_timer <= 0.0 {
                d.jiggle = 1.0;
                d.bulge = 0.0;
                d.vel_y = (d.vel_y + 42.0).min(240.0);
                if gw.beads.len() < caps.max_beads {
                    gw.beads.push(Bead {
                        local_x: d.local_x,
                        local_y: d.local_y,
                        radius: 1.8 * rain_cfg.drop_size,
                        life: 5.0,
                    });
                }
            }
        } else {
            d.jiggle = (d.jiggle - dt * 3.2).max(0.0);
            let excess = (d.mass - d.slip_threshold * 0.72).max(0.0);
            let target_speed = (36.0 + excess * 36.0 + d.mass * 12.0).clamp(36.0, 275.0);
            d.vel_y += (target_speed - d.vel_y) * (dt * 5.0).min(1.0);
            let speed = d.vel_y.clamp(32.0, 275.0);
            d.local_y += speed * dt;
            d.local_x = (d.local_x + d.steer_x * dt).clamp(3.0, (meta.w - 3.0).max(3.0));
            d.steer_x *= (-dt * 6.0).exp();

            // Cleanliness grip & speck catch on 6x6 grid
            let cell_y = (d.local_y / 6.0).floor() as i32;
            if cell_y != d.checked_cell_y {
                d.checked_cell_y = cell_y;
                let cell_x = (d.local_x / 6.0).floor() as i32;
                let h = hash2_u32(meta.hash_seed, cell_x, cell_y);
                if h < SPECK_SHARE && d.mass < LARGEST_DROP * 0.72 * rain_cfg.drop_size {
                    d.stall_timer = 0.14 + h * 4.5;
                } else {
                    // Subtle lateral wander along glass grain
                    d.steer_x += (h - 0.5) * 34.0;
                }
            }

            // Leave wet film & occasional beads behind (shedding small mass)
            if (d.local_y - d.last_film_y).abs() >= 7.0 {
                if gw.film.len() < caps.max_film {
                    let dy = d.local_y - prev_y;
                    let dx = d.local_x - prev_x;
                    gw.film.push(FilmPiece {
                        local_x: d.local_x,
                        local_y: d.local_y - 3.5,
                        width: (d.mass * 0.30).clamp(1.2, 3.0),
                        length: 8.0,
                        angle: dx.atan2(dy.max(0.1)),
                        life: rng.range(1.6, 2.8),
                        max_life: 2.8,
                    });
                }
                d.mass = (d.mass - 0.04 * rain_cfg.drop_size).max(2.0 * rain_cfg.drop_size);
                d.last_film_y = d.local_y;
            }
            if (d.local_y - d.last_bead_y).abs() >= 28.0 {
                if rng.f32() < 0.35 && gw.beads.len() < caps.max_beads {
                    gw.beads.push(Bead {
                        local_x: d.local_x,
                        local_y: d.local_y - 2.0,
                        radius: rng.range(1.4, 2.6) * rain_cfg.drop_size,
                        life: rng.range(3.0, 5.5),
                    });
                    d.mass = (d.mass - 0.28 * rain_cfg.drop_size).max(2.0 * rain_cfg.drop_size);
                }
                d.last_bead_y = d.local_y;
            }

            // Gather nearby spray & beads, steering toward absorbed mass
            let reach = d.mass * 1.4 + 2.5;
            let drop_x = d.local_x;
            let drop_y = d.local_y;
            let mut gained_mass = 0.0f32;
            let mut steer_accum = 0.0f32;

            gw.spray.retain(|sp| {
                let dx = sp.local_x - drop_x;
                let dy = sp.local_y - drop_y;
                if dx * dx + dy * dy <= reach * reach {
                    gained_mass += sp.radius * 0.25;
                    steer_accum += dx * 2.5;
                    false
                } else {
                    true
                }
            });
            gw.beads.retain(|b| {
                let dx = b.local_x - drop_x;
                let dy = b.local_y - drop_y;
                if dx * dx + dy * dy <= reach * reach {
                    gained_mass += b.radius * 0.22;
                    steer_accum += dx * 2.2;
                    false
                } else {
                    true
                }
            });
            d.mass = (d.mass + gained_mass).min(max_mass);
            d.steer_x += steer_accum;
            d.vel_y = (d.vel_y + gained_mass * 12.0).min(275.0);

            // Stick-slip re-pin if shed mass fell clearly below threshold
            if d.mass < d.slip_threshold * 0.88 {
                d.pinned = true;
                d.vel_y = 0.0;
                d.bulge = 0.22;
            }

            // Record wipe segment for CondensationSim whenever the drop moved appreciably
            let moved_sq = (d.local_x - prev_x).powi(2) + (d.local_y - prev_y).powi(2);
            if moved_sq > 0.25 {
                wipe_trails.push(DropWipeSegment {
                    prev_pos_logical: Vec2::new(meta.x + prev_x, meta.y + prev_y),
                    cur_pos_logical: Vec2::new(meta.x + d.local_x, meta.y + d.local_y),
                    radius_logical: (d.mass * 0.85).max(2.0),
                    window_id: meta.window_id,
                });
            }

            // Reached bottom bezel (accounting for rounded corners) -> feed HangingDrop
            let bottom_edge = meta.h - corner_drop(d.local_x, meta.w, meta.corner_r);
            if d.local_y >= bottom_edge {
                if meta.allow_hanging {
                    let hx = d.local_x.clamp(
                        meta.corner_r + 6.0,
                        (meta.w - meta.corner_r - 6.0).max(6.0),
                    );
                    if let Some(existing) =
                        gw.hanging.iter_mut().find(|h| (h.local_x - hx).abs() < 12.0)
                    {
                        existing.mass = (existing.mass + d.mass * 0.45).min(2.6);
                    } else if gw.hanging.len() < caps.max_hanging {
                        gw.hanging.push(HangingDrop {
                            local_x: hx,
                            mass: (d.mass * 0.45).min(2.4),
                            stretch: 0.0,
                        });
                    }
                }
                remove = true;
            }
        }

        if remove {
            gw.drops.swap_remove(i);
        } else {
            i += 1;
        }
    }

    // Coalesce close GlassDrops (`dist < r1 + r2`) with cubic volume conservation & jiggle impulse.
    merge_glass_drops(&mut gw.drops, max_mass);

    // Update hanging drops under bottom edge
    if meta.allow_hanging {
        for h in &mut gw.hanging {
            if h.mass >= HEAVY_HANGING {
                h.stretch += dt * 2.8;
                if h.stretch >= 1.0 {
                    let drop_mass = h.mass * 0.60;
                    h.mass *= 0.40;
                    h.stretch = 0.0;
                    detached_out.push(FallingDrop {
                        pos: Vec2::new(meta.x + h.local_x, meta.y + meta.h + 3.0),
                        vel: Vec2::new(wind_logical.x * 0.35, 160.0 + drop_mass * 35.0),
                        radius: ((2.6 + drop_mass * 1.4) * rain_cfg.drop_size).clamp(2.2, 8.5),
                        mass: drop_mass,
                        life: 0.0,
                        source_window_id: meta.window_id,
                    });
                }
            }
        }
        gw.hanging.retain(|h| h.mass > 0.35);
    } else {
        gw.hanging.clear();
    }
}

fn merge_glass_drops(drops: &mut Vec<GlassDrop>, max_mass: f32) {
    let mut i = 0;
    while i < drops.len() {
        let mut j = i + 1;
        let mut i_removed = false;
        while j < drops.len() {
            let dx = drops[i].local_x - drops[j].local_x;
            let dy = drops[i].local_y - drops[j].local_y;
            let r_sum = drops[i].mass + drops[j].mass;
            if dx * dx + dy * dy < r_sum * r_sum {
                let i_wins = drops[i].mass > drops[j].mass + 0.15
                    || ((drops[i].mass - drops[j].mass).abs() <= 0.15
                        && drops[i].local_y >= drops[j].local_y);
                let (winner_idx, loser_idx) = if i_wins { (i, j) } else { (j, i) };
                let m1 = drops[winner_idx].mass.max(0.1);
                let m2 = drops[loser_idx].mass.max(0.1);
                let v1 = drops[winner_idx].vel_y;
                let v2 = drops[loser_idx].vel_y;
                let s1 = drops[winner_idx].steer_x;
                let s2 = drops[loser_idx].steer_x;

                let new_mass = (m1.powi(3) + m2.powi(3)).cbrt().min(max_mass);
                let total_m = m1 + m2;
                let new_vel_y = ((v1 * m1 + v2 * m2) / total_m).clamp(0.0, 275.0);
                let new_steer = (s1 * m1 + s2 * m2) / total_m;

                let winner = &mut drops[winner_idx];
                winner.mass = new_mass;
                winner.vel_y = if new_mass >= winner.slip_threshold {
                    new_vel_y.max(48.0)
                } else {
                    new_vel_y
                };
                winner.steer_x = new_steer;
                winner.jiggle = 1.0;
                winner.bulge = 0.0;
                winner.stall_timer = 0.0;
                if new_mass >= winner.slip_threshold {
                    winner.pinned = false;
                }

                drops.swap_remove(loser_idx);
                if loser_idx == i {
                    i_removed = true;
                    break;
                }
            } else {
                j += 1;
            }
        }
        if !i_removed {
            i += 1;
        }
    }
}

fn emit_glass_blobs(
    gw: &WindowGlassState,
    meta: &GlassSurfaceMeta,
    upper_wins: &[VisWindow],
    mon_h: f32,
    scale: f32,
    drop_size: f32,
    blobs_out: &mut Vec<GpuGlassBlob>,
) {
    let is_occluded = |px: f32, py: f32| -> bool {
        if meta.z_rank == SCREEN_GLASS_Z_RANK {
            return false;
        }
        upper_wins.iter().any(|upper| {
            px >= upper.x && px <= upper.x + upper.w && py >= upper.y && py <= upper.y + upper.h
        })
    };

    let kind_drop = pack_glass_blob_kind(0, meta.z_rank);
    let kind_hanging = pack_glass_blob_kind(1, meta.z_rank);
    let kind_film = pack_glass_blob_kind(2, meta.z_rank);

    for f in &gw.film {
        let gx = meta.x + f.local_x;
        let gy = meta.y + f.local_y;
        if !is_occluded(gx, gy) {
            let fade = (f.life / f.max_life).clamp(0.0, 1.0);
            blobs_out.push(GpuGlassBlob {
                pos: [gx * scale, gy * scale],
                radius_px: f.width * scale,
                stretch_y: (f.length / f.width.max(0.5)).max(1.0),
                strength: fade * FILM_FIELD_STRENGTH,
                kind: kind_film,
                angle: f.angle,
                alpha: 1.0,
            });
        }
    }
    for sp in &gw.spray {
        let gx = meta.x + sp.local_x;
        let gy = meta.y + sp.local_y;
        if !is_occluded(gx, gy) {
            let fade = (sp.life / 4.0).clamp(0.0, 1.0);
            blobs_out.push(GpuGlassBlob {
                pos: [gx * scale, gy * scale],
                radius_px: sp.radius * scale,
                stretch_y: 1.0,
                strength: 1.0,
                kind: kind_drop,
                angle: 0.0,
                alpha: fade,
            });
        }
    }
    for b in &gw.beads {
        let gx = meta.x + b.local_x;
        let gy = meta.y + b.local_y;
        if !is_occluded(gx, gy) {
            let fade = (b.life / 3.0).clamp(0.0, 1.0);
            blobs_out.push(GpuGlassBlob {
                pos: [gx * scale, gy * scale],
                radius_px: b.radius * scale,
                stretch_y: 1.0,
                strength: 1.0,
                kind: kind_drop,
                angle: 0.0,
                alpha: fade,
            });
        }
    }
    for d in &gw.drops {
        let gx = meta.x + d.local_x;
        let gy = meta.y + d.local_y;
        if !is_occluded(gx, gy) {
            let jiggle_x = 1.0 + d.jiggle * 0.16 * (d.local_y * 0.4).sin();
            let base_stretch = if d.pinned { 1.08 } else { 1.28 };
            blobs_out.push(GpuGlassBlob {
                pos: [gx * scale, gy * scale],
                radius_px: d.mass * jiggle_x * scale,
                stretch_y: base_stretch + d.bulge * 0.35,
                strength: 1.0,
                kind: kind_drop,
                angle: 0.0,
                alpha: 1.0,
            });
        }
    }
    for h in &gw.hanging {
        let gx = meta.x + h.local_x;
        let gy = meta.y + meta.h + 0.5;
        if gy < mon_h - 2.0 && !is_occluded(gx, gy) {
            blobs_out.push(GpuGlassBlob {
                pos: [gx * scale, gy * scale],
                radius_px: (3.2 + h.mass * 1.8) * drop_size * scale,
                stretch_y: 1.15 + h.stretch * 1.45,
                strength: 1.0,
                kind: kind_hanging,
                angle: 0.0,
                alpha: 1.0,
            });
        }
    }
}

fn corner_drop(local_x: f32, width: f32, r: f32) -> f32 {
    if r <= 0.5 {
        return 0.0;
    }
    let dist_edge = local_x.min((width - local_x).max(0.0));
    if dist_edge >= r {
        return 0.0;
    }
    let dx = r - dist_edge;
    let y = (r * r - dx * dx).max(0.0).sqrt();
    (r - y).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAIN_STREAKS_WGSL_SRC: &str = include_str!("../shaders/rain_streaks.wgsl");

    fn test_monitor(width: u32, height: u32) -> MonitorInfo {
        MonitorInfo {
            id: 1,
            name: "DP-1".into(),
            x: 0,
            y: 0,
            width,
            height,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    fn test_window(id: u64, x: i32, y: i32, width: u32, height: u32) -> WindowRect {
        WindowRect {
            id,
            x,
            y,
            width,
            height,
            z_order: 1,
            app_class: "firefox".into(),
            ..Default::default()
        }
    }

    fn run_step(
        sim: &mut RainSim,
        mon: &MonitorInfo,
        windows: &[WindowRect],
        cfg: &RainConfig,
    ) -> RainOutput {
        sim.step(
            mon,
            windows,
            Vec2::new(10.0, 10.0),
            Vec2::ZERO,
            Vec2::new(80.0, 0.0),
            0.016,
            cfg,
            true,
            6.0,
            1.0,
            None,
        )
    }

    #[test]
    fn rain_sim_generates_streaks_splashes_and_glass_drops() {
        let mon = test_monitor(1920, 1080);
        let win = test_window(99, 200, 250, 800, 500);
        let cfg = RainConfig::default();
        let mut sim = RainSim::new(42);
        let mut saw_glass = false;
        for _ in 0..90 {
            let out = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
            assert!(!out.streaks.is_empty());
            if out.has_glass_drops {
                saw_glass = true;
            }
        }
        assert!(
            saw_glass,
            "expected rain hits on window to spawn wet-glass drops"
        );
    }

    #[test]
    fn glass_drops_are_large_enough_to_be_visible() {
        let mon = test_monitor(1920, 1080);
        let win = test_window(99, 200, 250, 800, 500);
        // Size must not collapse when opacity is lowered.
        let cfg = RainConfig {
            opacity: 0.30,
            ..RainConfig::default()
        };
        let mut sim = RainSim::new(7);
        let mut max_radius = 0.0f32;
        let mut max_strength = 0.0f32;
        for _ in 0..600 {
            let out = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
            for b in &out.glass_blobs {
                let (base_kind, z_rank) = unpack_glass_blob_kind(b.kind);
                assert!(z_rank >= 1, "window blob must pack non-zero z_rank");
                if base_kind == 0 && b.radius_px > max_radius {
                    max_radius = b.radius_px;
                    max_strength = b.strength;
                }
            }
        }
        assert!(
            max_radius * 2.0 >= 6.0,
            "running drop diameter regressed to {:.1} px at low opacity",
            max_radius * 2.0
        );
        assert!(
            (max_strength - 1.0).abs() < f32::EPSILON,
            "drop field amplitude must stay independent of opacity"
        );
    }

    #[test]
    fn wet_film_alpha_clears_the_visibility_threshold() {
        // Mirrors rain_glass.wgsl: field gain 0.35, alpha gain 0.40.
        let opacity = RainConfig::default().opacity;
        let film_alpha = FILM_FIELD_STRENGTH * 0.35 * 0.40 * opacity;
        assert!(
            film_alpha >= 0.02,
            "wet film alpha {film_alpha:.4} would be invisible"
        );
    }

    #[test]
    fn flush_top_windows_still_receive_splashes() {
        let mon = test_monitor(1920, 1080);
        let win = test_window(99, 0, 0, 800, 500);
        let cfg = RainConfig::default();
        let mut sim = RainSim::new(3);
        sim.streaks.push(Streak {
            pos: Vec2::new(100.0, -10.0),
            vel: Vec2::new(0.0, 900.0),
            depth: 0.9,
            base_fall_speed: 900.0,
        });
        let out = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
        assert!(
            out.streaks.iter().any(|s| s.kind == 1),
            "flush-top window must still get a splash"
        );
        assert!(
            sim.streaks[0].pos.y > 0.0,
            "flush-top impact must not respawn the streak"
        );
    }

    #[test]
    fn streak_density_is_area_based() {
        let cfg = RainConfig::default();
        let mut sim = RainSim::new(11);
        let out = run_step(&mut sim, &test_monitor(1920, 1080), &[], &cfg);
        let streaks = out.streaks.iter().filter(|s| s.kind == 0).count();
        assert!(
            (350..=450).contains(&streaks),
            "expected ~400 streaks at 1080p, got {streaks}"
        );
    }

    /// Regression test for the `self.streaks.truncate` bug: a detached `HangingDrop` must enter
    /// `falling_drops`, survive > 10 frames, fall downward as `kind == 2`, and splash/crown on impact.
    #[test]
    fn detached_hanging_drop_survives_over_ten_frames_and_falls_downward() {
        let mon = test_monitor(1920, 1080);
        let win = test_window(42, 300, 100, 600, 200); // bottom edge at y = 300
        let cfg = RainConfig::default();
        let mut sim = RainSim::new(19);

        // Prime window state and insert a heavy hanging drop right at detachment threshold.
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
        let gw = sim.windows.get_mut(&win.id).expect("window state created");
        gw.hanging.push(HangingDrop {
            local_x: 300.0,
            mass: 2.5,
            stretch: 0.99,
        });

        let mut alive_frames = 0usize;
        let mut first_y: Option<f32> = None;
        let mut last_y: Option<f32> = None;
        let mut saw_crown = false;

        for frame in 0..80 {
            let out = sim.step_rain(
                &mon,
                std::slice::from_ref(&win),
                Vec2::new(10.0, 10.0),
                Vec2::ZERO,
                Vec2::ZERO,
                0.016,
                &cfg,
                true,
                6.0,
                1.0,
                None,
                0.0,
                frame as f32 * 0.016,
                &[],
            );
            if let Some(fd) = out.streaks.iter().find(|s| s.kind == 2) {
                alive_frames += 1;
                if first_y.is_none() {
                    first_y = Some(fd.pos[1]);
                }
                last_y = Some(fd.pos[1]);
                assert!(out.has_active_falling_drops);
                assert!(out.active_falling_drops >= 1);
            }
            if out.streaks.iter().any(|s| s.kind == 3) {
                saw_crown = true;
            }
        }

        assert!(
            alive_frames > 10,
            "detached HangingDrop must live > 10 frames (lived {alive_frames})"
        );
        let y0 = first_y.expect("expected kind=2 falling drop");
        let y1 = last_y.expect("expected kind=2 falling drop");
        assert!(
            y1 > y0 + 200.0,
            "detached drop must fall downward significantly (start={y0:.1}, end={y1:.1})"
        );
        assert!(
            saw_crown,
            "expected falling drop / rain impact to emit impact crown (kind=3)"
        );
    }

    #[test]
    fn close_glass_drops_merge_conserving_volume() {
        let mon = test_monitor(1920, 1080);
        let win = test_window(77, 100, 100, 800, 600);
        let cfg = RainConfig {
            intensity: 0.0, // isolate droplet physics from new rain spawns
            ..RainConfig::default()
        };
        let mut sim = RainSim::new(5);
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);

        let m1 = 6.0f32;
        let m2 = 4.5f32;
        let expected_mass = (m1.powi(3) + m2.powi(3)).cbrt();

        let gw = sim.windows.get_mut(&win.id).unwrap();
        gw.drops.push(GlassDrop {
            local_x: 200.0,
            local_y: 120.0,
            mass: m1,
            slip_threshold: 5.0,
            pinned: false,
            vel_y: 80.0,
            steer_x: 0.0,
            stall_timer: 0.0,
            bulge: 0.0,
            jiggle: 0.0,
            last_bead_y: 120.0,
            last_film_y: 120.0,
            checked_cell_y: 20,
        });
        gw.drops.push(GlassDrop {
            local_x: 202.0,
            local_y: 122.0,
            mass: m2,
            slip_threshold: 5.0,
            pinned: true,
            vel_y: 0.0,
            steer_x: 0.0,
            stall_timer: 0.0,
            bulge: 0.0,
            jiggle: 0.0,
            last_bead_y: 122.0,
            last_film_y: 122.0,
            checked_cell_y: 20,
        });

        let out = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
        let gw = sim.windows.get(&win.id).unwrap();
        assert_eq!(gw.drops.len(), 1, "two close GlassDrops must merge into one");
        assert!(
            (gw.drops[0].mass - expected_mass).abs() < 0.25,
            "merged mass {:.3} should conserve cubic volume (~{:.3})",
            gw.drops[0].mass,
            expected_mass
        );
        assert!(
            (gw.drops[0].jiggle - 1.0).abs() < f32::EPSILON,
            "merge must trigger jiggle = 1.0"
        );
        assert!(
            !out.wipe_trails.is_empty(),
            "moving GlassDrop must emit DropWipeSegment trails"
        );
    }

    #[test]
    fn shrinking_window_detaches_and_prunes_out_of_bounds_drops() {
        let mon = test_monitor(1920, 1080);
        let big_win = test_window(55, 100, 100, 800, 600);
        let small_win = test_window(55, 100, 100, 300, 200);
        let cfg = RainConfig {
            intensity: 0.0,
            ..RainConfig::default()
        };
        let mut sim = RainSim::new(9);
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&big_win), &cfg);

        {
            let gw = sim.windows.get_mut(&big_win.id).unwrap();
            // Inside new bounds (300 x 200)
            gw.drops.push(GlassDrop {
                local_x: 120.0,
                local_y: 80.0,
                mass: 4.0,
                slip_threshold: 5.5,
                pinned: true,
                vel_y: 0.0,
                steer_x: 0.0,
                stall_timer: 0.0,
                bulge: 0.0,
                jiggle: 0.0,
                last_bead_y: 80.0,
                last_film_y: 80.0,
                checked_cell_y: 13,
            });
            // Outside new bounds (x > 300, y > 200)
            gw.drops.push(GlassDrop {
                local_x: 620.0,
                local_y: 450.0,
                mass: 6.0,
                slip_threshold: 5.0,
                pinned: false,
                vel_y: 60.0,
                steer_x: 0.0,
                stall_timer: 0.0,
                bulge: 0.0,
                jiggle: 0.0,
                last_bead_y: 450.0,
                last_film_y: 450.0,
                checked_cell_y: 75,
            });
            gw.spray.push(Droplet {
                local_x: 500.0,
                local_y: 350.0,
                radius: 2.0,
                life: 5.0,
            });
            gw.beads.push(Bead {
                local_x: 500.0,
                local_y: 350.0,
                radius: 2.0,
                life: 5.0,
            });
            gw.film.push(FilmPiece {
                local_x: 500.0,
                local_y: 350.0,
                width: 2.0,
                length: 8.0,
                angle: 0.0,
                life: 2.0,
                max_life: 2.8,
            });
            gw.hanging.push(HangingDrop {
                local_x: 500.0,
                mass: 1.5,
                stretch: 0.0,
            });
        }

        let out = run_step(&mut sim, &mon, std::slice::from_ref(&small_win), &cfg);
        let gw = sim.windows.get(&small_win.id).unwrap();
        assert_eq!(gw.drops.len(), 1, "only in-bounds drop should remain");
        assert!(gw.drops[0].local_x <= 300.0 && gw.drops[0].local_y <= 200.0);
        assert!(gw.spray.is_empty(), "out-of-bounds spray must be pruned");
        assert!(gw.beads.is_empty(), "out-of-bounds beads must be pruned");
        assert!(gw.film.is_empty(), "out-of-bounds film must be pruned");
        assert!(gw.hanging.is_empty(), "out-of-bounds hanging drop must detach");
        assert!(
            out.active_falling_drops >= 2,
            "detached out-of-bounds drop + hanging drop should enter falling_drops (got {})",
            out.active_falling_drops
        );
    }

    #[test]
    fn screen_drop_surface_generates_glass_blobs_with_zero_windows() {
        let mon = test_monitor(1920, 1080);
        let cfg = RainConfig {
            drop_surface: RainDropSurface::Screen,
            ..RainConfig::default()
        };
        let mut sim = RainSim::new(33);
        let mut saw_screen_blob = false;

        for _ in 0..60 {
            let out = run_step(&mut sim, &mon, &[], &cfg);
            for b in &out.glass_blobs {
                let (_, z_rank) = unpack_glass_blob_kind(b.kind);
                assert_eq!(
                    z_rank, SCREEN_GLASS_Z_RANK,
                    "screen glass blobs must use z_rank = 0xFFFF"
                );
                saw_screen_blob = true;
            }
        }

        assert!(
            saw_screen_blob,
            "RainDropSurface::Screen must generate glass blobs even with zero windows"
        );
    }

    #[test]
    fn external_drops_inject_into_glass_and_emit_wipe_trails() {
        let mon = test_monitor(1920, 1080);
        let cfg = RainConfig {
            intensity: 0.0,
            ..RainConfig::default()
        };
        let mut sim = RainSim::new(17);
        let ext = [ExternalGlassDrop {
            pos_logical: Vec2::new(400.0, 200.0),
            radius: 5.5,
            window_id: None,
        }];
        let out = sim.step_rain(
            &mon,
            &[],
            Vec2::ZERO,
            Vec2::ZERO,
            Vec2::ZERO,
            0.016,
            &cfg,
            true,
            6.0,
            1.0,
            None,
            0.0,
            0.016,
            &ext,
        );
        assert!(
            out.has_glass_drops,
            "external screen drop must produce glass blobs"
        );
        assert!(
            !out.wipe_trails.is_empty(),
            "heavy external drop should slide and emit wipe_trails"
        );
    }

    #[test]
    fn pinned_drop_swells_until_slip_threshold_then_breaks_free() {
        let mon = test_monitor(1920, 1080);
        let win = test_window(88, 100, 100, 800, 600);
        let cfg = RainConfig {
            intensity: 1.5,
            ..RainConfig::default()
        };
        let mut sim = RainSim::new(23);
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);

        let gw = sim.windows.get_mut(&win.id).unwrap();
        gw.drops.clear();
        gw.drops.push(GlassDrop {
            local_x: 200.0,
            local_y: 120.0,
            mass: 4.5,
            slip_threshold: 5.2,
            pinned: true,
            vel_y: 0.0,
            steer_x: 0.0,
            stall_timer: 0.0,
            bulge: 0.0,
            jiggle: 0.0,
            last_bead_y: 120.0,
            last_film_y: 120.0,
            checked_cell_y: 20,
        });

        // After 1 frame the drop is still below slip_threshold so it stays pinned at y = 120.
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
        let d = &sim.windows.get(&win.id).unwrap().drops[0];
        assert!(d.pinned, "drop below slip_threshold should stay pinned");
        assert!((d.local_y - 120.0).abs() < 1e-4, "pinned drop must not slide");

        // Feed spray directly onto the pinned drop so it swells past slip_threshold and breaks free.
        let gw = sim.windows.get_mut(&win.id).unwrap();
        gw.spray.push(Droplet {
            local_x: 200.5,
            local_y: 120.5,
            radius: 3.0,
            life: 6.0,
        });
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&win), &cfg);
        let d = &sim.windows.get(&win.id).unwrap().drops[0];
        assert!(!d.pinned, "swollen drop should break free past slip_threshold");
        assert!(
            d.local_y > 120.5,
            "broken-free drop must start running down the glass (y={:.2})",
            d.local_y
        );
    }

    #[test]
    fn falling_drop_impact_on_lower_window_spawns_splash_crown_and_glass_drop() {
        let mon = test_monitor(1920, 1080);
        let lower_win = test_window(102, 200, 400, 600, 400);
        let cfg = RainConfig {
            intensity: 0.0,
            ..RainConfig::default()
        };
        let mut sim = RainSim::new(29);
        let _ = run_step(&mut sim, &mon, std::slice::from_ref(&lower_win), &cfg);

        // Place a heavy FallingDrop right above the lower window's top edge (y = 400).
        sim.falling_drops.push(FallingDrop {
            pos: Vec2::new(450.0, 396.0),
            vel: Vec2::new(0.0, 420.0),
            radius: 4.5,
            mass: 4.5,
            life: 0.2,
            source_window_id: Some(999),
        });

        let out = run_step(&mut sim, &mon, std::slice::from_ref(&lower_win), &cfg);
        assert!(
            out.streaks.iter().any(|s| s.kind == 1),
            "impact on lower window must spawn ballistic splashes"
        );
        assert!(
            out.streaks.iter().any(|s| s.kind == 3),
            "impact on lower window must spawn an impact crown (kind = 3)"
        );
        let gw = sim.windows.get(&lower_win.id).unwrap();
        assert!(
            !gw.drops.is_empty() || !gw.spray.is_empty(),
            "impact on lower window must seed a new GlassDrop or spray"
        );
    }

    #[test]
    fn gpu_struct_sizes_offsets_and_wgsl_validate_with_naga() {
        assert_eq!(std::mem::size_of::<GpuRainUniforms>(), 32);
        assert_eq!(std::mem::size_of::<GpuRainStreak>(), 32);
        assert_eq!(std::mem::size_of::<GpuGlassBlob>(), 32);

        let module = naga::front::wgsl::parse_str(RAIN_STREAKS_WGSL_SRC).unwrap_or_else(|e| {
            panic!(
                "WGSL parse failed for rain_streaks.wgsl:\n{}",
                e.emit_to_string(RAIN_STREAKS_WGSL_SRC)
            )
        });
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .expect("rain_streaks.wgsl must pass naga validation");

        // Verify RainUniforms WGSL layout matches GpuRainUniforms exactly.
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("RainUniforms"))
            .expect("RainUniforms struct missing in rain_streaks.wgsl");
        let naga::TypeInner::Struct { members, span } = &ty.inner else {
            panic!("expected RainUniforms struct");
        };
        assert_eq!(*span as usize, std::mem::size_of::<GpuRainUniforms>());
        let expected_uniform_offsets = [
            ("screen_size", std::mem::offset_of!(GpuRainUniforms, screen_size)),
            (
                "premultiplied",
                std::mem::offset_of!(GpuRainUniforms, premultiplied),
            ),
            (
                "time_of_day_tint",
                std::mem::offset_of!(GpuRainUniforms, time_of_day_tint),
            ),
            (
                "time_of_day_hour",
                std::mem::offset_of!(GpuRainUniforms, time_of_day_hour),
            ),
            (
                "scale_factor",
                std::mem::offset_of!(GpuRainUniforms, scale_factor),
            ),
            ("_pad", std::mem::offset_of!(GpuRainUniforms, _pad)),
        ];
        for (name, offset) in expected_uniform_offsets {
            let member = members
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing RainUniforms.{name}"));
            assert_eq!(member.offset as usize, offset, "RainUniforms.{name}");
        }

        // Verify GpuRainStreak WGSL layout matches Rust struct.
        let (_, streak_ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("GpuRainStreak"))
            .expect("GpuRainStreak struct missing in rain_streaks.wgsl");
        let naga::TypeInner::Struct {
            members: streak_members,
            span: streak_span,
        } = &streak_ty.inner
        else {
            panic!("expected GpuRainStreak struct");
        };
        assert_eq!(*streak_span as usize, std::mem::size_of::<GpuRainStreak>());
        let expected_streak_offsets = [
            ("pos", std::mem::offset_of!(GpuRainStreak, pos)),
            ("vel", std::mem::offset_of!(GpuRainStreak, vel)),
            ("length_px", std::mem::offset_of!(GpuRainStreak, length_px)),
            (
                "thickness_px",
                std::mem::offset_of!(GpuRainStreak, thickness_px),
            ),
            ("alpha", std::mem::offset_of!(GpuRainStreak, alpha)),
            ("kind", std::mem::offset_of!(GpuRainStreak, kind)),
        ];
        for (name, offset) in expected_streak_offsets {
            let member = streak_members
                .iter()
                .find(|m| m.name.as_deref() == Some(name))
                .unwrap_or_else(|| panic!("missing GpuRainStreak.{name}"));
            assert_eq!(member.offset as usize, offset, "GpuRainStreak.{name}");
        }

        // Verify GpuGlassBlob field offsets too.
        assert_eq!(std::mem::offset_of!(GpuGlassBlob, pos), 0);
        assert_eq!(std::mem::offset_of!(GpuGlassBlob, radius_px), 8);
        assert_eq!(std::mem::offset_of!(GpuGlassBlob, stretch_y), 12);
        assert_eq!(std::mem::offset_of!(GpuGlassBlob, strength), 16);
        assert_eq!(std::mem::offset_of!(GpuGlassBlob, kind), 20);
        assert_eq!(std::mem::offset_of!(GpuGlassBlob, angle), 24);
        assert_eq!(std::mem::offset_of!(GpuGlassBlob, alpha), 28);
    }
}
