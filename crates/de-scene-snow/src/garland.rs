//! Garland wire with swags, snow accumulation/shedding, bulbs, and dynamic light.
//!
//! CPU simulation uses **logical** monitor-local pixels (scale factor folded out).
//! GPU instance data always uses **physical** pixels: positions, sizes, thickness
//! and `screen_size` are multiplied by the monitor scale where emitted.

use std::f32::consts::TAU;

use bytemuck::{Pod, Zeroable};
use de_core::config::{GarlandConfig, SnowConfig};
use de_core::math::{clamp_dt, wind_vector};
use de_core::types::{GarlandMode, GarlandPalette, MonitorInfo};
use glam::Vec2;

/// Classic palette (exactly the reference `kClassicPalette`).
pub const CLASSIC_PALETTE: [[f32; 3]; 5] = [
    [1.00, 0.75, 0.24],
    [1.00, 0.24, 0.22],
    [0.20, 0.90, 0.44],
    [0.26, 0.66, 1.00],
    [1.00, 0.48, 0.16],
];

/// Warm-white palette (reference `kWarmWhitePalette`).
pub const WARM_WHITE_PALETTE: [[f32; 3]; 4] = [
    [1.00, 0.85, 0.54],
    [1.00, 0.77, 0.40],
    [1.00, 0.91, 0.68],
    [1.00, 0.72, 0.34],
];

/// Winter-ice palette (reference `kWinterIcePalette`).
pub const WINTER_ICE_PALETTE: [[f32; 3]; 4] = [
    [0.32, 0.76, 1.00],
    [0.48, 0.94, 1.00],
    [0.90, 0.97, 1.00],
    [0.56, 0.66, 1.00],
];

/// Wire cross-section thickness in logical pixels (`2.6 * dpi` in the reference).
const WIRE_THICKNESS: f32 = 2.6;
/// Fixed top wire offset in logical pixels (`2.0 * dpi`).
const WIRE_TOP_Y: f32 = 2.0;

/// Returns the palette colors for the selected garland palette.
pub fn palette_colors(palette: GarlandPalette) -> &'static [[f32; 3]] {
    match palette {
        GarlandPalette::Classic => &CLASSIC_PALETTE,
        GarlandPalette::WarmWhite => &WARM_WHITE_PALETTE,
        GarlandPalette::WinterIce => &WINTER_ICE_PALETTE,
    }
}

/// GPU wire vertex (32 bytes), one per sampled swag point.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GpuWireVertex {
    /// Physical monitor-local position.
    pub pos: [f32; 2],
    pub normal: [f32; 2],
    /// Physical pixels.
    pub thickness: f32,
    /// `0..1` snow cap amount.
    pub snow_amt: f32,
    /// Logical arc coordinate used by the snow-lump noise.
    pub u_coord: f32,
    pub _pad: f32,
}

/// GPU bulb instance (32 bytes), also consumed by composite/icicles for lighting.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GpuBulbInstance {
    /// Physical monitor-local anchor on the wire.
    pub anchor_pos: [f32; 2],
    /// Physical pixel radius.
    pub size: f32,
    pub angle: f32,
    pub color: [f32; 3],
    pub brightness: f32,
}

/// Garland uniforms (32 bytes).
///
/// `time` is CPU-only: bulb brightness is baked per instance, matching the
/// reference shaders, so the uniform only needs the opacity.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GarlandUniforms {
    /// Physical pixels.
    pub screen_size: [f32; 2],
    pub dpi_scale: f32,
    pub opacity: f32,
    pub monitor_seed: f32,
    pub premultiplied: u32,
    pub _pad: [u32; 2],
}

/// Snow shed off the wire, in logical monitor-local pixels.
///
/// Wave 2 can feed these into the falling-snow/debris spawner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WireSnowShed {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub radius: f32,
}

/// Color + intensity sample from the nearest bulbs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GarlandLight {
    pub color: [f32; 3],
    pub intensity: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct Swag {
    base_sag: f32,
    wave_phase: f32,
    wave_amp: f32,
    sway_x: f32,
    sway_y: f32,
    vel_x: f32,
    vel_y: f32,
}

#[derive(Clone, Debug)]
struct Bulb {
    swag_index: usize,
    swag_u: f32,
    anchor_x: f32,
    anchor_y: f32,
    base_angle: f32,
    size: f32,
    color_index: usize,
    phase: f32,
    speed: f32,
    sway_angle: f32,
    sway_vel: f32,
    color: [f32; 3],
    brightness: f32,
}

/// Small deterministic LCG/xorshift RNG (no external dependency).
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

fn seed_for(monitor: &MonitorInfo) -> u32 {
    let lo = monitor.id as u32;
    let hi = (monitor.id >> 32) as u32;
    (lo ^ hi.wrapping_mul(0x9E37_79B9)).wrapping_mul(0x85EB_CA6B) | 1
}

/// Evaluates one point of the swag curve in logical pixels.
///
/// `bell = 4u(1-u)`, `ripple = sin(2πu + phase) * amp * bell`.
fn evaluate_point(
    swag: &Swag,
    swag_width: f32,
    num_swags: usize,
    swag_index: usize,
    u: f32,
) -> (f32, f32, f32) {
    let s = swag_index.min(num_swags.saturating_sub(1));
    let u = u.clamp(0.0, 1.0);
    let bell = 4.0 * u * (1.0 - u);
    let dbell = 4.0 * (1.0 - 2.0 * u);
    let ripple = (u * TAU + swag.wave_phase).sin() * swag.wave_amp * bell;
    let dripple = (TAU * (u * TAU + swag.wave_phase).cos() * bell
        + (u * TAU + swag.wave_phase).sin() * dbell)
        * swag.wave_amp;

    let base_x = (s as f32 + u) * swag_width;
    let eff_sag = swag.base_sag + swag.sway_y;
    let x = base_x + swag.sway_x * bell;
    let y = WIRE_TOP_Y + eff_sag * bell + ripple;
    let slope = (eff_sag * dbell + dripple) / swag_width.max(1.0);
    (x, y, slope)
}

fn seg_normal_down(a: Vec2, b: Vec2) -> Vec2 {
    let d = b - a;
    let len = d.length();
    if len < 1e-4 {
        Vec2::Y
    } else {
        Vec2::new(-d.y / len, d.x / len)
    }
}

/// Per-monitor garland state.
pub struct GarlandSim {
    rng: Rng,
    monitor_id: u64,
    logical_w: f32,
    logical_h: f32,
    dpi_scale: f32,
    screen_size: [f32; 2],
    num_swags: usize,
    swag_width: f32,
    samples_per_swag: usize,
    swags: Vec<Swag>,
    bulbs: Vec<Bulb>,
    wire_snow: Vec<f32>,
    wire: Vec<GpuWireVertex>,
    bulbs_gpu: Vec<GpuBulbInstance>,
    shed_events: Vec<WireSnowShed>,
    total_time: f32,
    monitor_seed: f32,
    opacity: f32,
    active: bool,
    palette: GarlandPalette,
    prev_cursor: Vec2,
    has_prev_cursor: bool,
}

impl GarlandSim {
    pub fn new(monitor: &MonitorInfo) -> Self {
        let mut sim = Self {
            rng: Rng(seed_for(monitor)),
            monitor_id: monitor.id,
            logical_w: monitor.logical_width().max(1.0),
            logical_h: monitor.logical_height().max(1.0),
            dpi_scale: monitor.scale_factor.max(0.25),
            screen_size: [monitor.width as f32, monitor.height as f32],
            num_swags: 0,
            swag_width: 0.0,
            samples_per_swag: 0,
            swags: Vec::new(),
            bulbs: Vec::new(),
            wire_snow: Vec::new(),
            wire: Vec::new(),
            bulbs_gpu: Vec::new(),
            shed_events: Vec::new(),
            total_time: 0.0,
            monitor_seed: 0.0,
            opacity: 1.0,
            active: false,
            palette: GarlandPalette::Classic,
            prev_cursor: Vec2::ZERO,
            has_prev_cursor: false,
        };
        sim.monitor_seed = sim.rng.range(0.0, 10.0);
        let cfg = GarlandConfig::default();
        sim.rebuild(monitor, &cfg);
        sim.active = true;
        sim
    }

    /// Advances the simulation one frame.
    ///
    /// `cursor_logical_local` and `cursor_vel` are in logical monitor-local
    /// pixels (and pixels/second). GPU buffers are refreshed with physical
    /// positions every call.
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        cursor_logical_local: Vec2,
        cursor_vel: Vec2,
        garland_cfg: &GarlandConfig,
        snow_cfg: &SnowConfig,
        dt_secs: f32,
    ) {
        self.shed_events.clear();

        if !garland_cfg.enabled {
            self.active = false;
            self.wire.clear();
            self.bulbs_gpu.clear();
            self.prev_cursor = cursor_logical_local;
            self.has_prev_cursor = true;
            return;
        }

        let logical_w = monitor.logical_width().max(1.0);
        let logical_h = monitor.logical_height().max(1.0);
        if !self.active
            || self.monitor_id != monitor.id
            || (self.logical_w - logical_w).abs() > 0.5
            || (self.logical_h - logical_h).abs() > 0.5
        {
            self.rebuild(monitor, garland_cfg);
            self.active = true;
        }

        if self.palette != garland_cfg.palette {
            self.palette = garland_cfg.palette;
            self.apply_palette();
        }
        self.logical_w = logical_w;
        self.logical_h = logical_h;
        self.dpi_scale = monitor.scale_factor.max(0.25);
        self.screen_size = [monitor.width as f32, monitor.height as f32];
        self.opacity = garland_cfg.opacity.clamp(0.0, 1.0);

        let dt = clamp_dt(dt_secs);
        self.total_time += dt;

        let wind = wind_vector(snow_cfg.wind_direction_deg, snow_cfg.wind_strength);
        let slow_breeze = (self.total_time * 0.17 + self.monitor_seed).sin() * 12.0
            + (self.total_time * 0.43 + 1.35).sin() * 7.0
            + (self.total_time * 0.09 + self.monitor_seed * 3.1).cos() * 8.0;
        let macro_wind_x = wind.x + slow_breeze;
        let gust_wave_speed = 0.95 + 0.45 * snow_cfg.gustiness.clamp(0.0, 1.0);

        let cursor_near_wire =
            self.has_prev_cursor && cursor_logical_local.y.min(self.prev_cursor.y) < 92.0;

        for s in 0..self.num_swags {
            let mut sw = self.swags[s];
            let mid_x = (s as f32 + 0.5) * self.swag_width;
            let local_gust = 0.5 + 0.5 * (mid_x * 0.005 - self.total_time * gust_wave_speed).sin();
            let target_x = ((macro_wind_x / 280.0) * (3.5 + 6.5 * local_gust)).clamp(-16.0, 16.0)
                + (self.total_time * 1.15 + s as f32 * 1.7).sin() * 1.4;
            let target_y = (self.total_time * 1.65 + s as f32 * 2.3).sin()
                * (0.9 + 1.4 * local_gust)
                - target_x.abs() * 0.14;

            if cursor_near_wire && dt > 1e-4 {
                let swag_x0 = s as f32 * self.swag_width;
                let swag_x1 = swag_x0 + self.swag_width;
                let min_x = cursor_logical_local.x.min(self.prev_cursor.x);
                let max_x = cursor_logical_local.x.max(self.prev_cursor.x);
                if max_x >= swag_x0 && min_x <= swag_x1 {
                    let u = ((cursor_logical_local.x - swag_x0) / self.swag_width.max(1.0))
                        .clamp(0.0, 1.0);
                    let (wx, wy, _) = evaluate_point(&sw, self.swag_width, self.num_swags, s, u);
                    let d = (cursor_logical_local - Vec2::new(wx, wy)).length();
                    if d < 34.0 {
                        let fall = 1.0 - d / 34.0;
                        let bell = 4.0 * u * (1.0 - u);
                        sw.vel_x +=
                            cursor_vel.x.clamp(-220.0, 220.0) * 0.28 * fall * bell * dt * 12.0;
                        sw.vel_y +=
                            cursor_vel.y.clamp(-180.0, 180.0) * 0.24 * fall * bell * dt * 12.0;
                        sw.wave_amp =
                            (sw.wave_amp + cursor_vel.length() * 0.008 * fall).min(7.5_f32);
                    }
                }
            }

            let acc_x = -32.0 * (sw.sway_x - target_x) - 4.2 * sw.vel_x;
            let acc_y = -44.0 * (sw.sway_y - target_y) - 4.8 * sw.vel_y;
            sw.vel_x += acc_x * dt;
            sw.vel_y += acc_y * dt;
            sw.sway_x = (sw.sway_x + sw.vel_x * dt).clamp(-26.0, 26.0);
            sw.sway_y = (sw.sway_y + sw.vel_y * dt).clamp(-14.0, 18.0);
            sw.wave_phase += dt * 11.5;
            sw.wave_amp *= (-3.4 * dt).exp();
            self.swags[s] = sw;
        }

        self.update_wire(snow_cfg, garland_cfg.snow_on_wire, macro_wind_x, dt);
        self.update_bulbs(
            monitor,
            cursor_logical_local,
            cursor_vel,
            garland_cfg.mode,
            macro_wind_x,
            gust_wave_speed,
            dt,
        );

        self.prev_cursor = cursor_logical_local;
        self.has_prev_cursor = true;
    }

    fn rebuild(&mut self, monitor: &MonitorInfo, cfg: &GarlandConfig) {
        let scale = monitor.scale_factor.max(0.25);
        let logical_w = monitor.logical_width().max(1.0);
        self.monitor_id = monitor.id;
        self.logical_w = logical_w;
        self.logical_h = monitor.logical_height().max(1.0);
        self.dpi_scale = scale;
        self.screen_size = [monitor.width as f32, monitor.height as f32];
        self.opacity = cfg.opacity.clamp(0.0, 1.0);

        self.num_swags = 3.max((logical_w / 295.0).round() as usize);
        self.swag_width = logical_w / self.num_swags as f32;
        self.samples_per_swag = 18.max((self.swag_width / 10.0).round() as usize);

        self.swags.clear();
        self.swags.reserve(self.num_swags);
        for _ in 0..self.num_swags {
            self.swags.push(Swag {
                base_sag: self.rng.range(24.0, 35.0),
                wave_phase: self.rng.range(0.0, TAU),
                ..Swag::default()
            });
        }

        let total_pts = self.num_swags * self.samples_per_swag + 1;
        self.wire_snow = vec![0.0; total_pts];
        if cfg.snow_on_wire {
            for (i, snow) in self.wire_snow.iter_mut().enumerate() {
                let u = (i % self.samples_per_swag) as f32 / self.samples_per_swag as f32;
                let bell = 4.0 * u * (1.0 - u);
                *snow = 0.20 + 0.45 * bell * self.rng.range(0.6, 1.0);
            }
        }

        let bulbs_per_swag = 5.max((self.swag_width / 48.0).round() as usize);
        self.bulbs.clear();
        let mut color_counter = 0usize;
        for s in 0..self.num_swags {
            for b in 0..bulbs_per_swag {
                let u = (b as f32 + 0.5) / bulbs_per_swag as f32;
                let (x, y, slope) =
                    evaluate_point(&self.swags[s], self.swag_width, self.num_swags, s, u);
                self.bulbs.push(Bulb {
                    swag_index: s,
                    swag_u: u,
                    anchor_x: x,
                    anchor_y: y + WIRE_THICKNESS * 0.25,
                    base_angle: (-slope * 0.42 + self.rng.range(-0.08, 0.08)).clamp(-0.35, 0.35),
                    size: self.rng.range(8.2, 9.6),
                    color_index: color_counter,
                    phase: self.rng.range(0.0, TAU),
                    speed: self.rng.range(1.3, 2.5),
                    sway_angle: 0.0,
                    sway_vel: 0.0,
                    color: [1.0, 1.0, 1.0],
                    brightness: 1.0,
                });
                color_counter += 1;
            }
        }

        self.palette = cfg.palette;
        self.apply_palette();
        self.wire = vec![GpuWireVertex::default(); total_pts];
        self.bulbs_gpu = vec![GpuBulbInstance::default(); self.bulbs.len()];
    }

    fn apply_palette(&mut self) {
        let colors = palette_colors(self.palette);
        for bulb in &mut self.bulbs {
            bulb.color = colors[bulb.color_index % colors.len()];
        }
    }

    fn update_wire(
        &mut self,
        snow_cfg: &SnowConfig,
        snow_on_wire: bool,
        macro_wind_x: f32,
        dt: f32,
    ) {
        let scale = self.dpi_scale;
        let total_pts = self.wire.len();
        if total_pts == 0 {
            return;
        }

        let mut pts = vec![Vec2::ZERO; total_pts];
        let mut idx = 0usize;
        let snow_rate = if snow_on_wire && snow_cfg.intensity > 0.001 {
            0.05 * snow_cfg.intensity.clamp(0.05, 2.0)
        } else {
            0.0
        };

        for s in 0..self.num_swags {
            let sw = self.swags[s];
            let swag_speed = sw.vel_x.hypot(sw.vel_y);
            let end_j = if s == self.num_swags - 1 {
                self.samples_per_swag
            } else {
                self.samples_per_swag - 1
            };
            for j in 0..=end_j {
                if idx >= total_pts {
                    break;
                }
                let u = j as f32 / self.samples_per_swag as f32;
                let (x, y, slope) = evaluate_point(&sw, self.swag_width, self.num_swags, s, u);
                pts[idx] = Vec2::new(x, y);

                let ws = &mut self.wire_snow[idx];
                if snow_on_wire {
                    let flat_factor = (1.0 - slope.abs() * 1.45).clamp(0.0, 1.0);
                    let max_cap = 0.25 + 0.72 * flat_factor;
                    if *ws < max_cap {
                        *ws = (*ws + snow_rate * flat_factor * dt).min(max_cap);
                    }
                    if swag_speed > 26.0 || sw.wave_amp > 2.2 {
                        let shed = (*ws).min(dt * (0.65 + swag_speed * 0.028));
                        *ws = (*ws - shed).max(0.0);
                        if shed > 0.025 && self.rng.f32() < 0.24 {
                            let vx =
                                sw.vel_x * 0.45 + macro_wind_x * 0.35 + self.rng.range(-35.0, 35.0);
                            let vy = sw.vel_y * 0.3 - self.rng.range(12.0, 45.0);
                            self.shed_events.push(WireSnowShed {
                                x,
                                y: y - 2.5,
                                vx,
                                vy,
                                radius: self.rng.range(2.2, 4.6),
                            });
                        }
                    }
                } else {
                    *ws = (*ws - dt * 0.5).max(0.0);
                }
                idx += 1;
            }
        }

        for i in 0..total_pts {
            let n_prev = if i > 0 {
                seg_normal_down(pts[i - 1], pts[i])
            } else {
                seg_normal_down(pts[0], pts[1.min(total_pts - 1)])
            };
            let n_next = if i + 1 < total_pts {
                seg_normal_down(pts[i], pts[i + 1])
            } else {
                n_prev
            };

            let mut m = n_prev + n_next;
            let mlen = m.length();
            if mlen < 1e-4 {
                m = Vec2::Y;
            } else {
                m /= mlen;
            }
            let denom = m.dot(n_next).max(0.58);
            let nscale = (1.0 / denom).min(1.55);

            self.wire[i] = GpuWireVertex {
                pos: [pts[i].x * scale, pts[i].y * scale],
                normal: [m.x * nscale, m.y * nscale],
                thickness: WIRE_THICKNESS * scale,
                snow_amt: self.wire_snow[i],
                u_coord: pts[i].x,
                _pad: 0.0,
            };
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_bulbs(
        &mut self,
        monitor: &MonitorInfo,
        cursor: Vec2,
        cursor_vel: Vec2,
        mode: GarlandMode,
        macro_wind_x: f32,
        gust_wave_speed: f32,
        dt: f32,
    ) {
        let scale = monitor.scale_factor.max(0.25);
        let w = self.logical_w.max(1.0);

        for i in 0..self.bulbs.len() {
            let mut b = self.bulbs[i].clone();
            let s = b.swag_index.min(self.num_swags.saturating_sub(1));
            let swag = self.swags[s];
            let (wx, wy, _) = evaluate_point(&swag, self.swag_width, self.num_swags, s, b.swag_u);
            b.anchor_x = wx;
            b.anchor_y = wy + WIRE_THICKNESS * 0.25;

            b.brightness = match mode {
                GarlandMode::Twinkle => {
                    let s1 = 0.5 + 0.5 * (self.total_time * b.speed + b.phase).sin();
                    let s2 = 0.5 + 0.5 * (self.total_time * (b.speed * 0.53) + b.phase * 1.9).sin();
                    0.28 + 0.72 * (0.65 * s1 + 0.35 * s2)
                }
                GarlandMode::Wave => {
                    let wave_pos = (b.anchor_x / w) * TAU * 2.2 - self.total_time * 2.4;
                    let s = 0.5 + 0.5 * wave_pos.sin();
                    0.20 + 0.80 * s.powf(1.4)
                }
                GarlandMode::Chase => {
                    let channel = (i % 3) as f32;
                    let phase = (self.total_time * 1.8 - channel * 0.3333 + 100.0).rem_euclid(1.0);
                    let pulse = (-((phase - 0.25) * 4.5).powi(2)).exp();
                    0.16 + 0.84 * pulse
                }
                GarlandMode::Steady => 0.90 + 0.10 * (self.total_time * 1.1 + b.phase).sin(),
            };

            let local_gust =
                0.5 + 0.5 * (b.anchor_x * 0.005 - self.total_time * gust_wave_speed).sin();
            let wind_target = ((macro_wind_x / 540.0) * (0.55 + 0.65 * local_gust))
                .clamp(-0.26, 0.26)
                - swag.vel_x / 380.0
                + (self.total_time * 1.35 + b.anchor_x * 0.008 + b.phase * 0.4).sin() * 0.035;

            if cursor.y < 105.0 {
                let dx = cursor.x - b.anchor_x;
                let dy = cursor.y - (b.anchor_y + b.size * 1.1);
                let hit_r = 48.0;
                let d_sq = dx * dx + dy * dy;
                if d_sq < hit_r * hit_r {
                    let fall = 1.0 - d_sq.sqrt() / hit_r;
                    b.sway_vel += (-cursor_vel.x / 140.0).clamp(-6.5, 6.5) * fall * dt * 15.0;
                }
            }

            let spring_acc = -42.0 * (b.sway_angle - wind_target) - 4.6 * b.sway_vel;
            b.sway_vel += spring_acc * dt;
            b.sway_angle = (b.sway_angle + b.sway_vel * dt).clamp(-0.56, 0.56);

            self.bulbs_gpu[i] = GpuBulbInstance {
                anchor_pos: [b.anchor_x * scale, b.anchor_y * scale],
                size: b.size * scale,
                angle: b.base_angle + b.sway_angle,
                color: b.color,
                brightness: b.brightness,
            };
            self.bulbs[i] = b;
        }
    }

    /// Wire vertices, logical geometry already converted to physical pixels.
    pub fn wire_vertices(&self) -> &[GpuWireVertex] {
        &self.wire
    }

    /// Bulb instances, physical monitor-local pixels.
    pub fn bulb_instances(&self) -> &[GpuBulbInstance] {
        &self.bulbs_gpu
    }

    pub fn bulb_count(&self) -> u32 {
        self.bulbs_gpu.len() as u32
    }

    /// Number of wire segments to draw (`wire.len() - 1`).
    pub fn wire_segment_count(&self) -> u32 {
        self.wire.len().saturating_sub(1) as u32
    }

    pub fn wire_vertex_count(&self) -> u32 {
        self.wire.len() as u32
    }

    /// Shed events produced by the most recent [`Self::step`].
    pub fn shed_events(&self) -> &[WireSnowShed] {
        &self.shed_events
    }

    /// Takes shed events, leaving the internal list empty.
    pub fn take_shed_events(&mut self) -> Vec<WireSnowShed> {
        std::mem::take(&mut self.shed_events)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Uniforms for the garland pipelines.
    pub fn uniforms(&self, premultiplied: bool) -> GarlandUniforms {
        GarlandUniforms {
            screen_size: self.screen_size,
            dpi_scale: self.dpi_scale,
            opacity: self.opacity,
            monitor_seed: self.monitor_seed,
            premultiplied: u32::from(premultiplied),
            _pad: [0; 2],
        }
    }

    /// Weighted light from all bulbs near `(x, y)` (logical coordinates).
    pub fn sample_light(&self, x: f32, y: f32, max_dist: f32) -> GarlandLight {
        if !self.active || self.bulbs.is_empty() || max_dist <= 0.0 || y > max_dist + 70.0 {
            return GarlandLight::default();
        }

        let max_dist_sq = max_dist * max_dist;
        let (mut r, mut g, mut b_sum, mut sum_w) = (0.0, 0.0, 0.0, 0.0);
        for bulb in &self.bulbs {
            let dx = x - bulb.anchor_x;
            if dx.abs() > max_dist {
                continue;
            }
            let dy = y - (bulb.anchor_y + bulb.size * 1.15);
            let d_sq = dx * dx + dy * dy;
            if d_sq >= max_dist_sq {
                continue;
            }
            let fall = 1.0 - d_sq.sqrt() / max_dist;
            let w = fall * fall * bulb.brightness;
            r += bulb.color[0] * w;
            g += bulb.color[1] * w;
            b_sum += bulb.color[2] * w;
            sum_w += w;
        }
        if sum_w <= 0.005 {
            return GarlandLight::default();
        }
        let inv = 1.0 / sum_w.max(1.0);
        GarlandLight {
            color: [r * inv, g * inv, b_sum * inv],
            intensity: sum_w.clamp(0.0, 1.0),
        }
    }

    /// Two nearest-bulb light samples (e.g. left/right icicle edges).
    pub fn sample_dual_bulb_light(
        &self,
        x: f32,
        y: f32,
        left_idx: usize,
        right_idx: usize,
        max_dist: f32,
    ) -> (GarlandLight, GarlandLight) {
        let fallback = GarlandLight {
            color: [1.0, 0.9, 0.7],
            intensity: 0.0,
        };
        if !self.active || self.bulbs.is_empty() || max_dist <= 0.0 {
            return (fallback, fallback);
        }

        let eval = |index: usize| -> GarlandLight {
            let Some(bulb) = self.bulbs.get(index) else {
                return fallback;
            };
            let dx = (bulb.anchor_x - x).abs();
            let dy = (y - bulb.anchor_y).max(0.0);
            let fall = (1.0 - (dx * dx + dy * 0.55 * dy * 0.55).sqrt() / max_dist).clamp(0.0, 1.0);
            GarlandLight {
                color: bulb.color,
                intensity: fall * fall * bulb.brightness,
            }
        };

        (eval(left_idx), eval(right_idx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            id: 7,
            name: "TEST".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    fn cfg() -> GarlandConfig {
        GarlandConfig::default()
    }

    fn snow_cfg() -> SnowConfig {
        SnowConfig::default()
    }

    #[test]
    fn gpu_struct_sizes_match_shader_layout() {
        assert_eq!(std::mem::size_of::<GpuWireVertex>(), 32);
        assert_eq!(std::mem::size_of::<GpuBulbInstance>(), 32);
        assert_eq!(std::mem::size_of::<GarlandUniforms>(), 32);
        assert_eq!(std::mem::offset_of!(GpuBulbInstance, color), 16);
        assert_eq!(std::mem::offset_of!(GarlandUniforms, premultiplied), 20);
    }

    #[test]
    fn palettes_are_sane() {
        assert_eq!(palette_colors(GarlandPalette::Classic), &CLASSIC_PALETTE);
        assert_eq!(CLASSIC_PALETTE.len(), 5);
        assert_eq!(WARM_WHITE_PALETTE.len(), 4);
        assert_eq!(WINTER_ICE_PALETTE.len(), 4);
        assert_eq!(CLASSIC_PALETTE[0], [1.00, 0.75, 0.24]);
        for [r, g, b] in CLASSIC_PALETTE
            .iter()
            .chain(WARM_WHITE_PALETTE.iter())
            .chain(WINTER_ICE_PALETTE.iter())
        {
            for c in [r, g, b] {
                assert!(c.is_finite() && (0.0..=1.0).contains(c));
            }
        }
    }

    #[test]
    fn swag_points_are_continuous_across_boundaries() {
        let mut sim = GarlandSim::new(&monitor());
        sim.step(
            &monitor(),
            Vec2::new(-500.0, -500.0),
            Vec2::ZERO,
            &cfg(),
            &snow_cfg(),
            0.016,
        );
        for s in 0..sim.num_swags - 1 {
            let end = evaluate_point(&sim.swags[s], sim.swag_width, sim.num_swags, s, 1.0);
            let start =
                evaluate_point(&sim.swags[s + 1], sim.swag_width, sim.num_swags, s + 1, 0.0);
            assert!(
                (end.0 - start.0).abs() < 0.01,
                "x discontinuity at swag {s}"
            );
            assert!(
                (end.1 - start.1).abs() < 0.01,
                "y discontinuity at swag {s}"
            );
        }
        for pair in sim.wire_vertices().windows(2) {
            let d = Vec2::new(
                pair[1].pos[0] - pair[0].pos[0],
                pair[1].pos[1] - pair[0].pos[1],
            )
            .length();
            assert!(d < 60.0, "wire sample gap too large: {d}");
        }
    }

    #[test]
    fn wind_moves_wire() {
        let m = monitor();
        let mut sim = GarlandSim::new(&m);
        let mut snow = snow_cfg();
        snow.wind_strength = 300.0;
        snow.wind_direction_deg = 0.0;
        let before = sim.wire_vertices()[sim.wire_vertices().len() / 2].pos;
        for _ in 0..30 {
            sim.step(
                &m,
                Vec2::new(-500.0, -500.0),
                Vec2::ZERO,
                &cfg(),
                &snow,
                0.016,
            );
        }
        let after = sim.wire_vertices()[sim.wire_vertices().len() / 2].pos;
        assert!(
            (after[0] - before[0]).abs() > 0.05,
            "wind did not move wire: {before:?} -> {after:?}"
        );
    }

    #[test]
    fn cursor_moves_wire() {
        let m = monitor();
        let mut windless = snow_cfg();
        windless.wind_strength = 0.0;
        windless.gustiness = 0.0;
        let mut touched = GarlandSim::new(&m);
        let mut untouched = GarlandSim::new(&m);

        for k in 0..30 {
            let x = 300.0 + (k % 10) as f32 * 60.0;
            touched.step(
                &m,
                Vec2::new(x, 10.0),
                Vec2::new(2400.0, 0.0),
                &cfg(),
                &windless,
                0.016,
            );
            untouched.step(
                &m,
                Vec2::new(-500.0, -500.0),
                Vec2::ZERO,
                &cfg(),
                &windless,
                0.016,
            );
        }
        let a = touched.wire_vertices()[touched.wire_vertices().len() / 2].pos;
        let b = untouched.wire_vertices()[untouched.wire_vertices().len() / 2].pos;
        assert!(
            (a[0] - b[0]).abs() + (a[1] - b[1]).abs() > 0.05,
            "cursor did not perturb wire: {a:?} vs {b:?}"
        );
    }

    #[test]
    fn shaking_wire_sheds_snow_events() {
        let m = monitor();
        let mut sim = GarlandSim::new(&m);
        let mut snow = snow_cfg();
        snow.wind_strength = 0.0;
        snow.intensity = 2.0;

        let mut shed = false;
        for k in 0..120 {
            let (x, vx) = if k % 2 == 0 {
                (411.0, 6000.0)
            } else {
                (686.0, -6000.0)
            };
            sim.step(
                &m,
                Vec2::new(x, 30.0),
                Vec2::new(vx, 0.0),
                &cfg(),
                &snow,
                0.016,
            );
            if !sim.shed_events().is_empty() {
                shed = true;
                break;
            }
        }
        assert!(shed, "no wire snow shed events under strong shaking");
    }

    #[test]
    fn light_sampling_is_finite_and_local() {
        let m = monitor();
        let mut sim = GarlandSim::new(&m);
        sim.step(
            &m,
            Vec2::new(-500.0, -500.0),
            Vec2::ZERO,
            &cfg(),
            &snow_cfg(),
            0.016,
        );
        let near = sim.sample_light(960.0, 30.0, 220.0);
        assert!(near.intensity > 0.0);
        assert!(near.color.iter().all(|c| c.is_finite()));
        let far = sim.sample_light(960.0, 900.0, 220.0);
        assert_eq!(far.intensity, 0.0);

        let (l, r) = sim.sample_dual_bulb_light(400.0, 30.0, 0, 1, 220.0);
        assert!(l.intensity >= 0.0 && r.intensity >= 0.0);
        assert!(l.color.iter().chain(r.color.iter()).all(|c| c.is_finite()));
    }

    #[test]
    fn garland_wgsl_parses_and_validates() {
        let src = include_str!("../shaders/garland.wgsl");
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
