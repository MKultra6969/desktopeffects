//! Rain, ballistic splashes, and window "Liquid Glass" droplet simulation (`RainSim`).
//!
//! Simulates falling rain streaks (with 3x wind sensitivity), top-edge micro-spray,
//! running glass drops with dust-speck catching/bulge/jiggle, drying wet film trails,
//! swelling/detaching hanging drops under window bottom edges, cursor wiper smearing,
//! and strong-shake shedding.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use de_core::config::RainConfig;
use de_core::policy::is_own_overlay_class;
use de_core::types::{MonitorInfo, WindowRect};
use glam::Vec2;

const RAIN_GRAVITY: f32 = 900.0;
const SPRAY_REACH: f32 = 14.0;
const MAX_SPRAY_DEPTH: f32 = 42.0;
const RUN_SHARE: f32 = 0.045;
const SPECK_SHARE: f32 = 0.05;
const LARGEST_DROP: f32 = 4.3;
const HEAVY_HANGING: f32 = 2.0;
const MAX_GLASS_DROPS_PER_WIN: usize = 20;
const MAX_SPRAY_PER_WIN: usize = 28;
const MAX_BEADS_PER_WIN: usize = 42;
const MAX_FILM_PER_WIN: usize = 48;
const MAX_HANGING_PER_WIN: usize = 16;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default)]
pub struct GpuRainStreak {
    pub pos: [f32; 2],
    pub vel: [f32; 2],
    pub length_px: f32,
    pub thickness_px: f32,
    pub alpha: f32,
    pub kind: u32, // 0 = rain streak, 1 = ballistic splash
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default)]
pub struct GpuGlassBlob {
    pub pos: [f32; 2],
    pub radius_px: f32,
    pub stretch_y: f32,
    pub strength: f32,
    pub kind: u32, // 0 = droplet/bead/drop, 1 = hanging pear, 2 = wet film streak
    pub angle: f32,
    pub _pad0: f32,
}

#[derive(Debug, Clone)]
struct Streak {
    pos: Vec2,
    vel: Vec2,
    depth: f32,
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
    prev_vel: Vec2,
    initialized: bool,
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

pub struct RainOutput {
    pub streaks: Vec<GpuRainStreak>,
    pub glass_blobs: Vec<GpuGlassBlob>,
    pub has_glass_drops: bool,
    pub any_lively: bool,
    pub any_interactive: bool,
}

struct Rng(u32);

impl Rng {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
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

pub struct RainSim {
    streaks: Vec<Streak>,
    splashes: Vec<Splash>,
    windows: HashMap<u64, WindowGlassState>,
    rng: Rng,
    prev_cursor_logical: Option<Vec2>,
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
            windows: HashMap::new(),
            rng: Rng(seed.max(1)),
            prev_cursor_logical: None,
        }
    }

    pub fn clear(&mut self) {
        self.streaks.clear();
        self.splashes.clear();
        self.windows.clear();
    }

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
        max_preset_particles: u32,
        rounded_corners: bool,
        corner_radius_cfg: f32,
        shake_sensitivity: f32,
        blow_gust: Option<(f32, f32)>,
    ) -> RainOutput {
        let dt = dt_secs.clamp(0.001, 0.05);
        let scale = monitor.scale_factor.max(0.25);
        let mon_w = monitor.logical_width().max(1.0);
        let mon_h = monitor.logical_height().max(1.0);

        let target_streaks = if rain_cfg.intensity <= 0.001 || rain_cfg.opacity <= 0.001 {
            0
        } else {
            let base = (max_preset_particles as f32 * 0.09).clamp(60.0, 2200.0);
            (base * rain_cfg.intensity).round().clamp(1.0, 3200.0) as usize
        };

        // Adjust streak pool size
        while self.streaks.len() < target_streaks {
            let depth = self.rng.range(0.35, 1.0);
            self.streaks.push(Streak {
                pos: Vec2::new(self.rng.range(-40.0, mon_w + 40.0), self.rng.range(-40.0, mon_h)),
                vel: Vec2::new(
                    wind_logical.x * rain_cfg.wind_sensitivity * (0.6 + 0.5 * depth),
                    self.rng.range(760.0, 1180.0) * (0.7 + 0.4 * depth),
                ),
                depth,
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
        let mut any_lively = !self.splashes.is_empty();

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

        // Update window glass physics (shake shedding + cursor wiper)
        for win in &vis_wins {
            let state = self.windows.entry(win.id).or_default();
            let cur_pos = Vec2::new(win.x, win.y);
            if !state.initialized {
                state.prev_pos = cur_pos;
                state.prev_vel = Vec2::ZERO;
                state.initialized = true;
            } else {
                let vel = (cur_pos - state.prev_pos) / dt;
                let acc = (vel - state.prev_vel) / dt;
                let jump = (cur_pos - state.prev_pos).length() > 180.0;
                state.prev_pos = cur_pos;
                state.prev_vel = vel;

                if jump {
                    state.spray.clear();
                    state.drops.clear();
                    state.beads.clear();
                    state.film.clear();
                    state.hanging.clear();
                } else {
                    let shake_metric = (acc.length() / 1600.0) * shake_sensitivity;
                    if shake_metric > 22.0 {
                        // Strong shake flings drops & hanging drops off glass!
                        for d in state.drops.drain(..) {
                            self.streaks.push(Streak {
                                pos: Vec2::new(win.x + d.local_x, win.y + d.local_y),
                                vel: vel * 0.5 + Vec2::new(self.rng.range(-40.0, 40.0), 180.0),
                                depth: 0.9,
                            });
                        }
                        for h in state.hanging.drain(..) {
                            self.streaks.push(Streak {
                                pos: Vec2::new(win.x + h.local_x, win.y + win.h + 2.0),
                                vel: vel * 0.5 + Vec2::new(0.0, 140.0),
                                depth: 0.9,
                            });
                        }
                        any_interactive = true;
                    }
                }
            }

            // Cursor wiper across window glass
            if rain_cfg.cursor_wiper_enabled
                && !win.is_panel
                && cursor_speed > 65.0
                && cursor_logical.x >= win.x - 16.0
                && cursor_logical.x <= win.x + win.w + 16.0
                && cursor_logical.y >= win.y - 16.0
                && cursor_logical.y <= win.y + win.h + 18.0
            {
                let wiper_r = 26.0;
                let local_c = Vec2::new(cursor_logical.x - win.x, cursor_logical.y - win.y);
                let local_p = Vec2::new(prev_cursor.x - win.x, prev_cursor.y - win.y);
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
                            let nx = (d.local_x + off.x).clamp(2.0, win.w - 2.0);
                            let ny = (d.local_y + off.y).clamp(2.0, win.h - 2.0);
                            smeared_beads.push(Bead {
                                local_x: nx,
                                local_y: ny,
                                radius: 1.3 + self.rng.range(0.0, 0.7),
                                life: 3.0,
                            });
                        }
                        false
                    } else {
                        true
                    }
                });
                for b in smeared_beads {
                    if state.beads.len() < MAX_BEADS_PER_WIN {
                        state.beads.push(b);
                    }
                }

                // Knock off hanging drops under bottom edge
                let mut knocked = Vec::new();
                state.hanging.retain(|h| {
                    let p = Vec2::new(h.local_x, win.h + 2.0);
                    let t = ((p - local_p).dot(seg) / seg_len_sq).clamp(0.0, 1.0);
                    if (p - (local_p + seg * t)).length() <= wiper_r + 6.0 {
                        knocked.push(Vec2::new(win.x + h.local_x, win.y + win.h + 3.0));
                        false
                    } else {
                        true
                    }
                });
                for pos in knocked {
                    self.streaks.push(Streak {
                        pos,
                        vel: Vec2::new(cursor_vel_logical.x * 0.25, 220.0),
                        depth: 0.95,
                    });
                }
            }
        }

        // Advance falling rain streaks & handle top-edge collisions
        let mut new_splashes = Vec::new();
        for s in &mut self.streaks {
            let target_vx = wind_logical.x * rain_cfg.wind_sensitivity * (0.6 + 0.5 * s.depth);
            s.vel.x += (target_vx - s.vel.x) * (dt * 6.0).min(1.0);
            if let Some((gx, gdir)) = blow_gust
                && (s.pos.x - gx).abs() < 220.0
            {
                s.vel.x += gdir * 900.0 * dt;
            }

            let prev_pos = s.pos;
            s.pos += s.vel * dt;

            // Wrap horizontally
            if s.pos.x < -40.0 {
                s.pos.x += mon_w + 80.0;
            } else if s.pos.x > mon_w + 40.0 {
                s.pos.x -= mon_w + 80.0;
            }

            // Check window top edge hit (highest Z-order first).
            // Skip windows flush with the top bezel (`w.y <= 4.0`) so falling rain streaks
            // are never trapped recycling in the top 15px of the monitor.
            let mut hit_win: Option<usize> = None;
            if s.vel.y > 0.0 && s.depth > 0.62 {
                for (wi, w) in vis_wins.iter().enumerate().rev() {
                    if s.pos.x >= w.x && s.pos.x <= w.x + w.w {
                        let edge_y = w.y + corner_drop(s.pos.x - w.x, w.w, w.corner_r);
                        if prev_pos.y <= edge_y && s.pos.y >= edge_y {
                            if w.y <= 4.0 {
                                break;
                            }
                            // Ensure not occluded at (s.pos.x, edge_y) by higher window
                            let occluded = vis_wins[wi + 1..].iter().any(|upper| {
                                s.pos.x >= upper.x
                                    && s.pos.x <= upper.x + upper.w
                                    && edge_y >= upper.y
                                    && edge_y <= upper.y + upper.h
                            });
                            if !occluded {
                                hit_win = Some(wi);
                            }
                            break;
                        }
                    }
                }
            }

            if let Some(wi) = hit_win {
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
                            size: self.rng.range(1.0, 1.9) * rain_cfg.drop_size,
                        });
                    }
                }

                if rain_cfg.glass_drops_enabled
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
                    if self.rng.f32() < RUN_SHARE
                        && gw.drops.len() < MAX_GLASS_DROPS_PER_WIN
                        && !near_top_drop
                    {
                        gw.drops.push(GlassDrop {
                            local_x,
                            local_y: start_y,
                            mass: self.rng.range(1.6, 2.6) * rain_cfg.drop_size,
                            vel_y: self.rng.range(26.0, 52.0),
                            steer_x: 0.0,
                            stall_timer: 0.0,
                            bulge: 0.0,
                            jiggle: 0.0,
                            last_bead_y: 0.0,
                            last_film_y: 0.0,
                            checked_cell_y: -1,
                        });
                    } else if gw.spray.len() < MAX_SPRAY_PER_WIN {
                        let depth_y =
                            4.0 + (-self.rng.f32().ln() * SPRAY_REACH).min(MAX_SPRAY_DEPTH);
                        let sy = corner_drop(local_x, w.w, w.corner_r) + depth_y;
                        if sy < w.h - 6.0 {
                            let merged = gw.spray.iter_mut().find(|sp| {
                                (sp.local_x - local_x).abs() < 12.0 && (sp.local_y - sy).abs() < 12.0
                            });
                            if let Some(sp) = merged {
                                sp.radius = (sp.radius + 0.2).min(1.55 * rain_cfg.drop_size);
                                sp.life = 9.0;
                            } else {
                                gw.spray.push(Droplet {
                                    local_x,
                                    local_y: sy,
                                    radius: self.rng.range(0.75, 1.25) * rain_cfg.drop_size,
                                    life: self.rng.range(6.0, 11.0),
                                });
                            }
                        }
                    }
                }

                // Respawn streak at top (across the full horizontal wrap span)
                s.pos = Vec2::new(
                    self.rng.range(-40.0, mon_w + 40.0),
                    -self.rng.range(10.0, 90.0),
                );
                continue;
            }

            // Screen bottom hit -> always splash (even without accumulation)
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
                            size: self.rng.range(1.2, 2.3) * rain_cfg.drop_size,
                        });
                    }
                }
                s.pos = Vec2::new(
                    self.rng.range(-40.0, mon_w + 40.0),
                    -self.rng.range(10.0, 90.0),
                );
            }
        }
        self.splashes.extend(new_splashes);
        if self.splashes.len() > 600 {
            let excess = self.splashes.len() - 600;
            self.splashes.drain(0..excess);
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

        // Advance window glass drops, beads, film, and hanging drops
        let mut detached_drops: Vec<(Vec2, f32)> = Vec::new();
        if rain_cfg.glass_drops_enabled {
            let face_drop_prob = (4.2 * rain_cfg.intensity.clamp(0.0, 2.5) * dt).min(0.25);
            let face_spray_prob = (9.0 * rain_cfg.intensity.clamp(0.0, 2.5) * dt).min(0.40);
            for (wi, w) in vis_wins.iter().enumerate() {
                if w.is_panel {
                    continue;
                }
                let Some(gw) = self.windows.get_mut(&w.id) else {
                    continue;
                };

                // Seed natural sparse raindrops onto windows flush against top bezel (`w.y <= 4.0`),
                // or softly onto any large glass pane without creating top-edge pileups.
                if w.w > 72.0 && w.h > 96.0 && (w.y <= 4.0 || self.rng.f32() < 0.35) {
                    let seed_face_drop = self.rng.f32() < face_drop_prob;
                    let seed_face_spray = !seed_face_drop && self.rng.f32() < face_spray_prob;
                    if (seed_face_drop && gw.drops.len() < MAX_GLASS_DROPS_PER_WIN)
                        || (seed_face_spray && gw.spray.len() < MAX_SPRAY_PER_WIN)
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
                                    (d.local_x - fx).abs() < 26.0 && (d.local_y - fy).abs() < 26.0
                                })
                            {
                                gw.drops.push(GlassDrop {
                                    local_x: fx,
                                    local_y: fy,
                                    mass: self.rng.range(1.6, 2.6) * rain_cfg.drop_size,
                                    vel_y: self.rng.range(24.0, 50.0),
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
                                    (sp.local_x - fx).abs() < 16.0 && (sp.local_y - fy).abs() < 16.0
                                })
                            {
                                gw.spray.push(Droplet {
                                    local_x: fx,
                                    local_y: fy,
                                    radius: self.rng.range(0.75, 1.25) * rain_cfg.drop_size,
                                    life: self.rng.range(6.0, 10.0),
                                });
                            }
                        }
                    }
                }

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

                let mut i = 0;
                while i < gw.drops.len() {
                    let mut remove = false;
                    let d = &mut gw.drops[i];

                    if d.stall_timer > 0.0 {
                        d.stall_timer -= dt;
                        d.bulge = (d.bulge + dt * 3.5).min(1.0);
                        if d.stall_timer <= 0.0 {
                            d.jiggle = 1.0;
                            d.bulge = 0.0;
                            d.vel_y = (d.vel_y + 42.0).min(240.0);
                            if gw.beads.len() < MAX_BEADS_PER_WIN {
                                gw.beads.push(Bead {
                                    local_x: d.local_x,
                                    local_y: d.local_y,
                                    radius: 0.85,
                                    life: 5.0,
                                });
                            }
                        }
                    } else {
                        d.jiggle = (d.jiggle - dt * 3.2).max(0.0);
                        let speed = (d.vel_y + d.mass * 24.0).clamp(32.0, 260.0);
                        let prev_y = d.local_y;
                        let prev_x = d.local_x;
                        d.local_y += speed * dt;
                        d.local_x = (d.local_x + d.steer_x * dt).clamp(3.0, (w.w - 3.0).max(3.0));
                        d.steer_x *= (-dt * 6.0).exp();

                        // Cleanliness grip & speck catch on 6x6 grid
                        let cell_y = (d.local_y / 6.0).floor() as i32;
                        if cell_y != d.checked_cell_y {
                            d.checked_cell_y = cell_y;
                            let cell_x = (d.local_x / 6.0).floor() as i32;
                            let h = hash2_u32(w.id, cell_x, cell_y);
                            if h < SPECK_SHARE && d.mass < LARGEST_DROP * 0.72 {
                                d.stall_timer = 0.14 + h * 4.5;
                            } else {
                                // Subtle lateral wander along glass grain
                                d.steer_x += (h - 0.5) * 34.0;
                            }
                        }

                        // Leave wet film & occasional beads behind
                        if (d.local_y - d.last_film_y).abs() >= 7.0 {
                            if gw.film.len() < MAX_FILM_PER_WIN {
                                let dy = d.local_y - prev_y;
                                let dx = d.local_x - prev_x;
                                gw.film.push(FilmPiece {
                                    local_x: d.local_x,
                                    local_y: d.local_y - 3.5,
                                    width: (d.mass * 0.45).clamp(0.75, 1.75),
                                    length: 8.0,
                                    angle: dx.atan2(dy.max(0.1)),
                                    life: self.rng.range(1.6, 2.8),
                                    max_life: 2.8,
                                });
                            }
                            d.last_film_y = d.local_y;
                        }
                        if (d.local_y - d.last_bead_y).abs() >= 28.0 {
                            if self.rng.f32() < 0.35 && gw.beads.len() < MAX_BEADS_PER_WIN {
                                gw.beads.push(Bead {
                                    local_x: d.local_x,
                                    local_y: d.local_y - 2.0,
                                    radius: self.rng.range(0.60, 1.00),
                                    life: self.rng.range(3.0, 5.5),
                                });
                                d.mass = (d.mass - 0.10).max(1.0);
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
                        d.mass = (d.mass + gained_mass).min(LARGEST_DROP * rain_cfg.drop_size);
                        d.steer_x += steer_accum;
                        d.vel_y = (d.vel_y + gained_mass * 12.0).min(240.0);

                        // Reached bottom bezel (accounting for rounded corners) -> feed HangingDrop only
                        // when bottom edge is above the monitor bottom bezel!
                        let bottom_edge = w.h - corner_drop(d.local_x, w.w, w.corner_r);
                        if d.local_y >= bottom_edge {
                            if w.y + w.h < mon_h - 4.0 {
                                let hx = d
                                    .local_x
                                    .clamp(w.corner_r + 6.0, (w.w - w.corner_r - 6.0).max(6.0));
                                if let Some(existing) =
                                    gw.hanging.iter_mut().find(|h| (h.local_x - hx).abs() < 12.0)
                                {
                                    existing.mass = (existing.mass + d.mass * 0.45).min(2.6);
                                } else if gw.hanging.len() < MAX_HANGING_PER_WIN {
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

                // Update hanging drops under bottom edge
                for h in &mut gw.hanging {
                    if h.mass >= HEAVY_HANGING {
                        h.stretch += dt * 2.8;
                        if h.stretch >= 1.0 {
                            let drop_mass = h.mass * 0.60;
                            h.mass *= 0.40;
                            h.stretch = 0.0;
                            detached_drops.push((
                                Vec2::new(w.x + h.local_x, w.y + w.h + 3.0),
                                drop_mass,
                            ));
                        }
                    }
                }
                gw.hanging.retain(|h| h.mass > 0.35);

                if !gw.drops.is_empty() || !gw.hanging.is_empty() {
                    any_lively = true;
                }
            }
        }

        for (pos, mass) in detached_drops {
            self.streaks.push(Streak {
                pos,
                vel: Vec2::new(wind_logical.x * 0.35, 160.0 + mass * 35.0),
                depth: 0.95,
            });
        }

        // Emit GPU instances in physical pixels
        let mut streaks_out = Vec::with_capacity(self.streaks.len() + self.splashes.len());
        let opacity = rain_cfg.opacity.clamp(0.0, 1.0);
        if opacity > 0.005 {
            for s in &self.streaks {
                let len = (20.0 + s.depth * 22.0) * rain_cfg.drop_size * scale;
                let thick = (1.35 + s.depth * 0.95) * rain_cfg.drop_size * scale;
                streaks_out.push(GpuRainStreak {
                    pos: [s.pos.x * scale, s.pos.y * scale],
                    vel: [s.vel.x * scale, s.vel.y * scale],
                    length_px: len,
                    thickness_px: thick,
                    alpha: (0.42 + s.depth * 0.48) * opacity,
                    kind: 0,
                });
            }
            for sp in &self.splashes {
                let fade = 1.0 - (sp.life / sp.max_life).clamp(0.0, 1.0);
                streaks_out.push(GpuRainStreak {
                    pos: [sp.pos.x * scale, sp.pos.y * scale],
                    vel: [sp.vel.x * scale, sp.vel.y * scale],
                    length_px: sp.size * 3.0 * scale,
                    thickness_px: sp.size * scale,
                    alpha: fade * 0.80 * opacity,
                    kind: 1,
                });
            }
        }

        let mut blobs_out = Vec::new();
        if rain_cfg.glass_drops_enabled && opacity > 0.005 {
            for (wi, w) in vis_wins.iter().enumerate() {
                if w.is_panel {
                    continue;
                }
                let Some(gw) = self.windows.get(&w.id) else {
                    continue;
                };
                let is_occluded = |px: f32, py: f32| -> bool {
                    vis_wins[wi + 1..].iter().any(|upper| {
                        px >= upper.x
                            && px <= upper.x + upper.w
                            && py >= upper.y
                            && py <= upper.y + upper.h
                    })
                };

                for f in &gw.film {
                    let gx = w.x + f.local_x;
                    let gy = w.y + f.local_y;
                    if !is_occluded(gx, gy) {
                        let fade = (f.life / f.max_life).clamp(0.0, 1.0);
                        blobs_out.push(GpuGlassBlob {
                            pos: [gx * scale, gy * scale],
                            radius_px: f.width * scale,
                            stretch_y: (f.length / f.width.max(0.5)).max(1.0),
                            strength: fade * 0.30 * opacity,
                            kind: 2,
                            angle: f.angle,
                            _pad0: 0.0,
                        });
                    }
                }
                for sp in &gw.spray {
                    let gx = w.x + sp.local_x;
                    let gy = w.y + sp.local_y;
                    if !is_occluded(gx, gy) {
                        let fade = (sp.life / 4.0).clamp(0.0, 1.0);
                        blobs_out.push(GpuGlassBlob {
                            pos: [gx * scale, gy * scale],
                            radius_px: sp.radius * scale,
                            stretch_y: 1.0,
                            strength: fade * opacity,
                            kind: 0,
                            angle: 0.0,
                            _pad0: 0.0,
                        });
                    }
                }
                for b in &gw.beads {
                    let gx = w.x + b.local_x;
                    let gy = w.y + b.local_y;
                    if !is_occluded(gx, gy) {
                        let fade = (b.life / 3.0).clamp(0.0, 1.0);
                        blobs_out.push(GpuGlassBlob {
                            pos: [gx * scale, gy * scale],
                            radius_px: b.radius * scale,
                            stretch_y: 1.0,
                            strength: fade * opacity,
                            kind: 0,
                            angle: 0.0,
                            _pad0: 0.0,
                        });
                    }
                }
                for d in &gw.drops {
                    let gx = w.x + d.local_x;
                    let gy = w.y + d.local_y;
                    if !is_occluded(gx, gy) {
                        let jiggle_x = 1.0 + d.jiggle * 0.16 * (d.local_y * 0.4).sin();
                        blobs_out.push(GpuGlassBlob {
                            pos: [gx * scale, gy * scale],
                            radius_px: d.mass * jiggle_x * scale,
                            stretch_y: 1.28 + d.bulge * 0.35,
                            strength: opacity,
                            kind: 0,
                            angle: 0.0,
                            _pad0: 0.0,
                        });
                    }
                }
                for h in &gw.hanging {
                    let gx = w.x + h.local_x;
                    let gy = w.y + w.h + 0.5;
                    if gy < mon_h - 2.0 && !is_occluded(gx, gy) {
                        blobs_out.push(GpuGlassBlob {
                            pos: [gx * scale, gy * scale],
                            radius_px: (0.9 + h.mass * 0.75) * scale,
                            stretch_y: 1.15 + h.stretch * 1.45,
                            strength: opacity,
                            kind: 1,
                            angle: 0.0,
                            _pad0: 0.0,
                        });
                    }
                }
            }
        }

        let has_glass_drops = !blobs_out.is_empty();
        RainOutput {
            streaks: streaks_out,
            glass_blobs: blobs_out,
            has_glass_drops,
            any_lively,
            any_interactive,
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

    #[test]
    fn rain_sim_generates_streaks_splashes_and_glass_drops() {
        let mon = MonitorInfo {
            id: 1,
            name: "DP-1".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        };
        let win = WindowRect {
            id: 99,
            x: 200,
            y: 250,
            width: 800,
            height: 500,
            z_order: 1,
            app_class: "firefox".into(),
            ..Default::default()
        };
        let cfg = RainConfig::default();
        let mut sim = RainSim::new(42);
        let mut saw_glass = false;
        for _ in 0..90 {
            let out = sim.step(
                &mon,
                std::slice::from_ref(&win),
                Vec2::new(10.0, 10.0),
                Vec2::ZERO,
                Vec2::new(25.0, 0.0),
                0.016,
                &cfg,
                15_000,
                true,
                6.0,
                1.0,
                None,
            );
            assert!(!out.streaks.is_empty());
            if out.has_glass_drops {
                saw_glass = true;
            }
        }
        assert!(saw_glass, "expected rain hits on window to spawn liquid glass drops");
    }
}
