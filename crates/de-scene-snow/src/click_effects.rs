//! Click-triggered fireworks and snowflake bursts.
//!
//! The simulation is monitor-local and runs in **logical** pixels (`dpi = 1.0`).
//! Callers multiply positions/radii by `monitor.scale_factor` when uploading the
//! particle instances or the air-puff uniform, since the WGSL pass works in
//! physical pixels.
//!
//! Reference: `WinterOverlay/src/scene.cpp` (`SpawnFireworkBurst`,
//! `SpawnSnowflakeBurst`, `UpdateClickParticles`) and
//! `shaders/click_particles.wgsl` (port of `VS_/PS_ClickParticle`).

use bytemuck::{Pod, Zeroable};
use de_core::types::{ClickEffectStyle, MonitorInfo, SoundEvent, SoundEventKind};
use glam::Vec2;

/// Hard cap on live click particles; the oldest particle (highest `age/max_age`)
/// is replaced when the buffer is full.
pub const MAX_CLICK_PARTICLES: usize = 960;

pub const CLICK_KIND_COMET: f32 = 0.0;
pub const CLICK_KIND_GLITTER: f32 = 1.0;
pub const CLICK_KIND_RING: f32 = 2.0;
pub const CLICK_KIND_SNOWFLAKE: f32 = 3.0;
pub const CLICK_KIND_DUST: f32 = 4.0;

pub const FIREWORK_PALETTE_COUNT: usize = 6;
/// Air-puff impulse lifetime; `step` decays the strength linearly over this time.
pub const AIR_PUFF_SECS: f32 = 0.12;
pub const MIN_CLICK_SCALE: f32 = 0.4;
pub const MAX_CLICK_SCALE: f32 = 2.0;

const TAU: f32 = std::f32::consts::TAU;

/// GPU particle instance, byte-compatible with `click_particles.wgsl`
/// (`ClickParticle`) and with the reference `ClickParticleInstance`.
///
/// Layout (64 bytes): `pos` 0, `prev_pos` 8, `radius` 16, `rotation` 20,
/// `alpha` 24, `kind` 28, `color` 32, `life` 44, `seed` 48, `glow` 52,
/// `tilt_cos` 56, `extra` 60.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuClickParticle {
    pub pos: [f32; 2],
    pub prev_pos: [f32; 2],
    pub radius: f32,
    pub rotation: f32,
    pub alpha: f32,
    pub kind: f32,
    pub color: [f32; 3],
    pub life: f32,
    pub seed: f32,
    pub glow: f32,
    pub tilt_cos: f32,
    pub extra: f32,
}

/// Uniform block for `click_particles.wgsl` (32 bytes, physical pixels).
#[repr(C, align(16))]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ClickUniforms {
    /// Monitor size in physical pixels.
    pub screen_size: [f32; 2],
    pub time: f32,
    pub opacity: f32,
    /// Non-zero when the swapchain uses `PreMultiplied` alpha.
    pub premultiplied: u32,
    /// Explicit padding; keeps the WGSL struct at 32 bytes.
    pub _pad: [u32; 3],
}

/// A snowflake that settled on a visible drift, in logical monitor-local pixels.
/// `amount` is the drift mass to add (logical px of height).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct ClickSnowDeposit {
    pub x: f32,
    pub y: f32,
    pub amount: f32,
    pub radius: f32,
}

/// Visible drift surface the burst snowflakes may settle on.
/// `x0..x1` horizontal span and `y` surface height, logical monitor-local pixels.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct ClickDriftSurface {
    pub x0: f32,
    pub x1: f32,
    pub y: f32,
}

/// Immediate result of a click burst.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct ClickBurstOutcome {
    pub sound: Option<SoundEvent>,
    /// Monitor-local **logical** pixels; multiply by `monitor.scale_factor`
    /// before writing `SimUniforms.click_puff_pos` (physical pixels).
    pub puff_pos: Vec2,
    /// 1.0 at spawn, linearly decaying to 0 over [`AIR_PUFF_SECS`].
    pub puff_strength: f32,
}

/// Current air-puff state, monitor-local logical pixels.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ClickPuff {
    pub pos: Vec2,
    pub strength: f32,
}

#[derive(Copy, Clone)]
struct FireworkPalette {
    primary: [f32; 3],
    secondary: [f32; 3],
    accent: [f32; 3],
    multicolor: bool,
}

/// The six reference shells; the sixth is rainbow/multicolor.
const FIREWORK_PALETTES: [FireworkPalette; FIREWORK_PALETTE_COUNT] = [
    FireworkPalette {
        primary: [1.00, 0.80, 0.24],
        secondary: [1.00, 0.26, 0.30],
        accent: [1.00, 0.95, 0.68],
        multicolor: false,
    },
    FireworkPalette {
        primary: [0.20, 0.88, 1.00],
        secondary: [0.46, 0.54, 1.00],
        accent: [0.90, 0.98, 1.00],
        multicolor: false,
    },
    FireworkPalette {
        primary: [0.22, 0.94, 0.52],
        secondary: [1.00, 0.82, 0.28],
        accent: [0.80, 1.00, 0.88],
        multicolor: false,
    },
    FireworkPalette {
        primary: [1.00, 0.28, 0.66],
        secondary: [1.00, 0.62, 0.16],
        accent: [1.00, 0.84, 0.95],
        multicolor: false,
    },
    FireworkPalette {
        primary: [1.00, 0.84, 0.34],
        secondary: [1.00, 0.54, 0.14],
        accent: [1.00, 0.97, 0.80],
        multicolor: false,
    },
    FireworkPalette {
        primary: [1.00, 0.78, 0.24],
        secondary: [0.24, 0.86, 1.00],
        accent: [1.00, 0.28, 0.36],
        multicolor: true,
    },
];

const FIREWORK_RAINBOW: [[f32; 3]; 6] = [
    [1.00, 0.82, 0.22],
    [1.00, 0.26, 0.32],
    [0.20, 0.88, 1.00],
    [0.24, 0.94, 0.52],
    [1.00, 0.34, 0.74],
    [1.00, 0.58, 0.16],
];

#[derive(Copy, Clone)]
struct ClickParticle {
    pos: Vec2,
    tail: Vec2,
    vel: Vec2,
    radius: f32,
    end_radius: f32,
    rotation: f32,
    rot_vel: f32,
    age: f32,
    max_age: f32,
    drag: f32,
    gravity: f32,
    wind_factor: f32,
    tail_rate: f32,
    tilt_angle: f32,
    tilt_vel: f32,
    flutter_amp: f32,
    flutter_freq: f32,
    flutter_phase: f32,
    color: [f32; 3],
    seed: f32,
    glow: f32,
    kind: f32,
    extra: f32,
    crackle_left: bool,
    can_stick: bool,
}

impl Default for ClickParticle {
    fn default() -> Self {
        Self {
            pos: Vec2::ZERO,
            tail: Vec2::ZERO,
            vel: Vec2::ZERO,
            radius: 1.0,
            end_radius: 1.0,
            rotation: 0.0,
            rot_vel: 0.0,
            age: 0.0,
            max_age: 1.0,
            drag: 1.0,
            gravity: 0.0,
            wind_factor: 0.0,
            tail_rate: 0.0,
            tilt_angle: 0.0,
            tilt_vel: 0.0,
            flutter_amp: 0.0,
            flutter_freq: 0.0,
            flutter_phase: 0.0,
            color: [1.0; 3],
            seed: 0.0,
            glow: 1.0,
            kind: CLICK_KIND_COMET,
            extra: 0.0,
            crackle_left: false,
            can_stick: false,
        }
    }
}

/// Defaults are the common Peony-ish profile; each archetype overrides its own deltas.
#[derive(Copy, Clone)]
struct CometSpec {
    origin: Vec2,
    angle: f32,
    speed: f32,
    lift: f32,
    radius: (f32, f32),
    end_scale: f32,
    max_age: (f32, f32),
    drag: (f32, f32),
    gravity: (f32, f32),
    wind: f32,
    tail_rate: (f32, f32),
    color: [f32; 3],
    glow: (f32, f32),
    extra: f32,
    crackle_chance: f32,
}

impl Default for CometSpec {
    fn default() -> Self {
        Self {
            origin: Vec2::ZERO,
            angle: 0.0,
            speed: 200.0,
            lift: 40.0,
            radius: (1.7, 2.8),
            end_scale: 0.4,
            max_age: (0.62, 0.98),
            drag: (2.3, 3.1),
            gravity: (235.0, 315.0),
            wind: 0.20,
            tail_rate: (6.0, 8.8),
            color: [1.0; 3],
            glow: (0.90, 1.15),
            extra: 0.85,
            crackle_chance: 0.0,
        }
    }
}

/// Per-monitor click burst simulation.
pub struct ClickEffectsSim {
    items: Vec<ClickParticle>,
    gpu: Vec<GpuClickParticle>,
    burst_counter: u32,
    rng: u32,
    puff_pos: Vec2,
    puff_age: f32,
    puff_active: bool,
}

impl Default for ClickEffectsSim {
    fn default() -> Self {
        Self::new()
    }
}

impl ClickEffectsSim {
    pub fn new() -> Self {
        Self {
            items: Vec::with_capacity(MAX_CLICK_PARTICLES),
            gpu: Vec::with_capacity(MAX_CLICK_PARTICLES),
            burst_counter: 0,
            rng: 0x5EED_C1EC,
            puff_pos: Vec2::ZERO,
            puff_age: 0.0,
            puff_active: false,
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.gpu.clear();
        self.puff_active = false;
        self.puff_age = 0.0;
    }

    pub fn is_active(&self) -> bool {
        !self.items.is_empty() || self.puff_active
    }

    /// Particle instances for this frame, built by [`Self::step`].
    pub fn particles(&self) -> &[GpuClickParticle] {
        &self.gpu
    }

    /// Remaining air-puff impulse, or `None` once it has decayed.
    pub fn puff(&self) -> Option<ClickPuff> {
        if !self.puff_active {
            return None;
        }
        let strength = (1.0 - self.puff_age / AIR_PUFF_SECS).clamp(0.0, 1.0);
        (strength > 0.0).then_some(ClickPuff {
            pos: self.puff_pos,
            strength,
        })
    }

    /// Spawns a click burst at `at` (logical monitor-local pixels).
    ///
    /// `scale` is the configured effect scale, clamped to `0.4..=2.0`.
    /// The returned puff position is logical; scale it for the GPU uniform.
    #[allow(clippy::too_many_arguments)]
    pub fn trigger(
        &mut self,
        _monitor: &MonitorInfo,
        at: Vec2,
        style: ClickEffectStyle,
        scale: f32,
        with_sound: bool,
    ) -> ClickBurstOutcome {
        if !at.is_finite() || !scale.is_finite() {
            return ClickBurstOutcome::default();
        }
        let scale = scale.clamp(MIN_CLICK_SCALE, MAX_CLICK_SCALE);
        self.burst_counter = self.burst_counter.wrapping_add(1);
        self.puff_pos = at;
        self.puff_age = 0.0;
        self.puff_active = true;

        let sound = match style {
            ClickEffectStyle::Fireworks => self.spawn_firework(at, scale, with_sound).1,
            ClickEffectStyle::Snowflakes => {
                self.spawn_snowflakes(at, scale, [0.76, 0.92, 1.0], 0.0, with_sound)
            }
            ClickEffectStyle::Mixed => {
                let (tint, sound) = self.spawn_firework(at, scale * 0.80, with_sound);
                self.spawn_snowflakes(at, scale * 0.74, tint, 0.52, false);
                sound
            }
        };

        ClickBurstOutcome {
            sound,
            puff_pos: at,
            puff_strength: 1.0,
        }
    }

    /// Advances particle physics and rebuilds the GPU instance list.
    ///
    /// All inputs are logical monitor-local pixels. `wind` is the macro wind in
    /// logical px/s, `weather_gust` scales the snowflake turbulence, and
    /// `surfaces` are visible drift tops for snowflake settling.
    /// `garland_color`/`garland_intensity` are an optional plain light tint
    /// (intensity 0 disables it); no garland module dependency is involved.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        dt: f32,
        time: f32,
        wind: Vec2,
        weather_gust: f32,
        surfaces: &[ClickDriftSurface],
        garland_color: [f32; 3],
        garland_intensity: f32,
    ) -> Vec<ClickSnowDeposit> {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        let time = if time.is_finite() { time } else { 0.0 };
        let wind = if wind.is_finite() { wind } else { Vec2::ZERO };
        let weather_gust = if weather_gust.is_finite() {
            weather_gust.clamp(0.0, 2.0)
        } else {
            0.0
        };
        let garland_intensity = if garland_intensity.is_finite() {
            garland_intensity.clamp(0.0, 1.0)
        } else {
            0.0
        };

        let w = monitor.logical_width().max(1.0);
        let h = monitor.logical_height().max(1.0);

        self.puff_age += dt;
        if self.puff_age >= AIR_PUFF_SECS {
            self.puff_active = false;
        }

        let mut items = std::mem::take(&mut self.items);
        let mut rng = self.rng;
        let mut crackles: Vec<ClickParticle> = Vec::with_capacity(24);
        let mut deposits = Vec::new();

        self.gpu.clear();
        self.gpu.reserve(items.len().min(MAX_CLICK_PARTICLES));

        let mut i = 0;
        while i < items.len() {
            let p = &mut items[i];
            p.age += dt;

            if p.age >= p.max_age
                || p.pos.x < -120.0
                || p.pos.x > w + 120.0
                || p.pos.y > h + 90.0
                || p.pos.y < -120.0
            {
                items.swap_remove(i);
                continue;
            }

            let prev_y = p.pos.y;
            let life = clamp01(p.age / p.max_age.max(0.01));

            if p.kind < 0.5 {
                // CLICK_KIND_COMET: firework streak.
                {
                    let drag_mul = (-p.drag * dt).exp();
                    p.vel.x = p.vel.x * drag_mul + (wind.x * p.wind_factor) * (1.0 - drag_mul);
                    p.vel.y = p.vel.y * drag_mul + p.gravity * dt;
                    p.pos += p.vel * dt;

                    let tail_blend = 1.0 - (-p.tail_rate * dt).exp();
                    p.tail += (p.pos - p.tail) * tail_blend;

                    if p.crackle_left && life >= 0.64 {
                        p.crackle_left = false;
                        let pop_count = if rand01(&mut rng) < 0.5 { 3 } else { 4 };
                        for _ in 0..pop_count {
                            let c_ang = rand01(&mut rng) * TAU;
                            let c_spd = rand_range(&mut rng, 38.0, 105.0);
                            let radius = rand_range(&mut rng, 3.4, 5.8);
                            crackles.push(ClickParticle {
                                pos: p.pos,
                                tail: p.pos,
                                vel: p.vel * 0.25 + Vec2::new(c_ang.cos(), c_ang.sin()) * c_spd
                                    - Vec2::new(0.0, 16.0),
                                radius,
                                end_radius: radius * 0.4,
                                rotation: rand01(&mut rng) * TAU,
                                rot_vel: rand_range(&mut rng, -4.0, 4.0),
                                max_age: rand_range(&mut rng, 0.24, 0.44),
                                drag: 4.2,
                                gravity: 150.0,
                                wind_factor: 0.2,
                                color: [
                                    (p.color[0] * 0.65 + 0.35).min(1.0),
                                    (p.color[1] * 0.65 + 0.35).min(1.0),
                                    (p.color[2] * 0.65 + 0.35).min(1.0),
                                ],
                                seed: rand01(&mut rng) * 100.0,
                                glow: 1.2,
                                kind: CLICK_KIND_GLITTER,
                                ..ClickParticle::default()
                            });
                        }
                    }

                    let fade_in = smoothstep(0.0, 0.05, life);
                    let fade_out = 1.0 - smoothstep(0.50, 1.0, life);
                    let flicker = if life > 0.55 {
                        0.68 + 0.32 * (time * 34.0 + p.seed * TAU).sin()
                    } else {
                        1.0
                    };
                    let radius = p.radius + (p.end_radius - p.radius) * life;
                    self.gpu.push(gpu_instance(
                        p,
                        p.pos,
                        p.tail,
                        radius,
                        p.rotation,
                        fade_in * fade_out * flicker,
                        life,
                        1.0,
                    ));
                    i += 1;
                }
            } else if p.kind < 1.5 {
                // CLICK_KIND_GLITTER: twinkling star / crackle pop.
                let drag_mul = (-p.drag * dt).exp();
                p.vel.x = p.vel.x * drag_mul + (wind.x * p.wind_factor) * (1.0 - drag_mul);
                p.vel.y = p.vel.y * drag_mul + p.gravity * dt;
                p.pos += p.vel * dt;
                p.rotation += p.rot_vel * dt;

                let fade_in = smoothstep(0.0, 0.12, life);
                let fade_out = 1.0 - smoothstep(0.35, 1.0, life);
                let twinkle = 0.52 + 0.48 * (time * 22.0 + p.seed * 11.7).sin();
                let radius = p.radius + (p.end_radius - p.radius) * life;
                self.gpu.push(gpu_instance(
                    p,
                    p.pos,
                    p.pos,
                    radius,
                    p.rotation,
                    fade_in * fade_out * twinkle,
                    life,
                    1.0,
                ));
                i += 1;
            } else if p.kind < 2.5 {
                // CLICK_KIND_RING: expanding impact flash / frost ripple.
                let ease = 1.0 - (1.0 - life).powi(3);
                let cur_radius = p.radius + (p.end_radius - p.radius) * ease;
                let alpha = 1.0 - smoothstep(0.10, 1.0, life);
                self.gpu.push(gpu_instance(
                    p,
                    p.pos,
                    p.pos,
                    cur_radius,
                    p.rotation + life * 0.45,
                    alpha,
                    life,
                    1.0,
                ));
                i += 1;
            } else if p.kind < 3.5 {
                // CLICK_KIND_SNOWFLAKE: burst crystal, then wind-borne flutter.
                p.flutter_phase += p.flutter_freq * dt;
                let glide = (p.flutter_phase.cos()) * p.flutter_amp;
                let gust_swirl = weather_gust
                    * 38.0
                    * (time * 1.7 + p.seed * 0.37 + p.flutter_phase * 0.35).sin();
                let target_vx = wind.x * p.wind_factor + glide + gust_swirl;
                let target_vy = p.gravity + wind.y * 0.55;

                let blend = 1.0 - (-p.drag * dt).exp();
                p.vel.x += (target_vx - p.vel.x) * blend;
                p.vel.y += (target_vy - p.vel.y) * blend;
                p.pos += p.vel * dt;

                let calm_rot = if p.rot_vel >= 0.0 { 0.85 } else { -0.85 };
                p.rot_vel += (calm_rot - p.rot_vel) * (1.0 - (-2.4 * dt).exp());
                p.rotation += p.rot_vel * dt;

                let calm_tilt = if p.tilt_vel >= 0.0 { 1.15 } else { -1.15 };
                p.tilt_vel += (calm_tilt - p.tilt_vel) * (1.0 - (-2.0 * dt).exp());
                p.tilt_angle += p.tilt_vel * dt;

                let mut landed = false;
                if p.can_stick && p.age > 0.28 && p.vel.y > 14.0 && !surfaces.is_empty() {
                    for surface in surfaces {
                        if p.pos.x < surface.x0 || p.pos.x > surface.x1 {
                            continue;
                        }
                        if prev_y <= surface.y + 4.5 && p.pos.y >= surface.y - 1.5 {
                            // 0.85 = window-ledge mass factor from the reference.
                            let amount = (0.65 + p.radius * 0.22) * 0.85;
                            deposits.push(ClickSnowDeposit {
                                x: p.pos.x,
                                y: surface.y,
                                amount,
                                radius: p.radius,
                            });
                            landed = true;
                            break;
                        }
                    }
                }
                if landed {
                    items.swap_remove(i);
                    continue;
                }

                let pop_in = smoothstep(0.0, 0.09, life);
                let fade_out = 1.0 - smoothstep(0.62, 1.0, life);
                let scale_pop = 0.62 + 0.38 * smoothstep(0.0, 0.14, life);
                let flash_cool = 1.0 - smoothstep(0.08, 0.65, life);
                let tint_amt = p.glow * flash_cool;
                let garland = [
                    garland_color[0] * garland_intensity * 0.35,
                    garland_color[1] * garland_intensity * 0.35,
                    garland_color[2] * garland_intensity * 0.35,
                ];
                let color = [
                    (p.color[0] * tint_amt + garland[0]).min(1.0),
                    (p.color[1] * tint_amt + garland[1]).min(1.0),
                    (p.color[2] * tint_amt + garland[2]).min(1.0),
                ];
                let mut inst = gpu_instance(
                    p,
                    p.pos,
                    p.pos,
                    p.radius * scale_pop,
                    p.rotation,
                    pop_in * fade_out * 0.94,
                    life,
                    p.tilt_angle.cos(),
                );
                inst.color = color;
                inst.glow = tint_amt;
                self.gpu.push(inst);
                i += 1;
            } else {
                // CLICK_KIND_DUST: diamond dust / soft mist puff.
                let blend = 1.0 - (-p.drag * dt).exp();
                p.vel.x += (wind.x * p.wind_factor - p.vel.x) * blend;
                p.vel.y += (p.gravity - p.vel.y) * blend;
                p.pos += p.vel * dt;
                p.rotation += p.rot_vel * dt;

                let fade_in = smoothstep(0.0, 0.12, life);
                let fade_out = 1.0 - smoothstep(0.38, 1.0, life);
                let radius = p.radius + (p.end_radius - p.radius) * life;
                let alpha = fade_in * fade_out * if p.extra > 0.5 { 0.56 } else { 0.90 };
                self.gpu.push(gpu_instance(
                    p, p.pos, p.pos, radius, p.rotation, alpha, life, 1.0,
                ));
                i += 1;
            }
        }

        for ck in crackles {
            push_particle(&mut items, ck);
        }

        self.rng = rng;
        self.items = items;
        deposits
    }

    fn spawn_firework(
        &mut self,
        at: Vec2,
        scale: f32,
        with_sound: bool,
    ) -> ([f32; 3], Option<SoundEvent>) {
        let mut rng = self.rng;
        let pal_idx = ((self.burst_counter as usize) * 5 + 1) % FIREWORK_PALETTE_COUNT;
        let pal = FIREWORK_PALETTES[pal_idx];
        let arch = (self.burst_counter % 4) as usize;
        let tint = pal.primary;

        // 1) Impact flash + expanding ring.
        push_particle(
            &mut self.items,
            ClickParticle {
                pos: at,
                tail: at,
                radius: 5.0,
                end_radius: rand_range(&mut rng, 40.0, 52.0) * scale,
                rotation: rand01(&mut rng) * TAU,
                max_age: 0.24,
                color: pal.primary,
                seed: rand01(&mut rng) * 100.0,
                glow: 0.90,
                kind: CLICK_KIND_RING,
                ..ClickParticle::default()
            },
        );

        // 2) Main comets for the cycling archetype.
        let base_angle = rand01(&mut rng) * TAU;
        match arch {
            // Chrysanthemum / Willow: long silky arcs.
            1 => {
                let count = scaled_count(28.0, 14, scale);
                for i in 0..count {
                    let ang = base_angle
                        + (i as f32 / count as f32) * TAU
                        + rand_range(&mut rng, -0.16, 0.16);
                    let ring_bias = rand_range(&mut rng, 0.32, 1.0).sqrt();
                    let color = color_for(&mut rng, i, pal_idx, 0.28);
                    let spec = CometSpec {
                        origin: at,
                        angle: ang,
                        speed: (195.0 + 235.0 * ring_bias) * scale,
                        lift: 54.0,
                        radius: (1.8, 2.7),
                        end_scale: 0.35,
                        max_age: (0.78, 1.14),
                        drag: (2.0, 2.7),
                        gravity: (295.0, 370.0),
                        wind: 0.24,
                        tail_rate: (4.6, 6.8),
                        color,
                        glow: (0.95, 1.2),
                        extra: 1.0,
                        crackle_chance: 0.58,
                    };
                    spawn_comet(&mut self.items, &mut rng, spec);
                }
            }
            // Star Crown: even outer ring + contrasting inner bloom.
            2 => {
                let outer = scaled_count(18.0, 10, scale);
                for i in 0..outer {
                    let ang = base_angle
                        + (i as f32 / outer as f32) * TAU
                        + rand_range(&mut rng, -0.07, 0.07);
                    let color = color_for(&mut rng, i, pal_idx, 0.30);
                    let spec = CometSpec {
                        origin: at,
                        angle: ang,
                        speed: rand_range(&mut rng, 275.0, 355.0) * scale,
                        lift: 36.0,
                        radius: (1.9, 2.8),
                        end_scale: 0.42,
                        max_age: (0.68, 0.96),
                        drag: (2.3, 2.9),
                        gravity: (240.0, 310.0),
                        wind: 0.18,
                        tail_rate: (6.2, 8.6),
                        color,
                        glow: (0.90, 1.15),
                        extra: 0.85,
                        crackle_chance: 0.35,
                    };
                    spawn_comet(&mut self.items, &mut rng, spec);
                }
                let inner = scaled_count(13.0, 8, scale);
                for i in 0..inner {
                    let ang = base_angle
                        + (i as f32 + 0.5) / inner as f32 * TAU
                        + rand_range(&mut rng, -0.18, 0.18);
                    let color = if pal.multicolor {
                        FIREWORK_RAINBOW[(i + 2) % FIREWORK_RAINBOW.len()]
                    } else {
                        pal.secondary
                    };
                    let spec = CometSpec {
                        origin: at,
                        angle: ang,
                        speed: rand_range(&mut rng, 125.0, 210.0) * scale,
                        lift: 24.0,
                        radius: (1.6, 2.4),
                        end_scale: 0.4,
                        max_age: (0.55, 0.82),
                        drag: (2.7, 3.4),
                        gravity: (200.0, 265.0),
                        wind: 0.22,
                        tail_rate: (7.5, 10.5),
                        color,
                        glow: (1.0, 1.0),
                        extra: 0.7,
                        crackle_chance: 0.0,
                    };
                    spawn_comet(&mut self.items, &mut rng, spec);
                }
            }
            // Double Bloom: fast outer burst + complementary inner core.
            3 => {
                let outer = scaled_count(21.0, 12, scale);
                for i in 0..outer {
                    let ang = base_angle
                        + (i as f32 / outer as f32) * TAU
                        + rand_range(&mut rng, -0.14, 0.14);
                    let color = if pal.multicolor {
                        FIREWORK_RAINBOW[i % FIREWORK_RAINBOW.len()]
                    } else {
                        pal.primary
                    };
                    let spec = CometSpec {
                        origin: at,
                        angle: ang,
                        speed: rand_range(&mut rng, 280.0, 405.0) * scale,
                        lift: 44.0,
                        radius: (1.9, 2.9),
                        end_scale: 0.4,
                        max_age: (0.72, 1.02),
                        drag: (2.4, 3.1),
                        gravity: (250.0, 320.0),
                        wind: 0.20,
                        tail_rate: (5.8, 8.2),
                        color,
                        glow: (1.05, 1.05),
                        extra: 0.9,
                        crackle_chance: 0.42,
                    };
                    spawn_comet(&mut self.items, &mut rng, spec);
                }
                let inner = scaled_count(14.0, 8, scale);
                for i in 0..inner {
                    let ang = rand01(&mut rng) * TAU;
                    let color = if pal.multicolor {
                        FIREWORK_RAINBOW[(i + 3) % FIREWORK_RAINBOW.len()]
                    } else {
                        pal.secondary
                    };
                    let spec = CometSpec {
                        origin: at,
                        angle: ang,
                        speed: rand_range(&mut rng, 115.0, 215.0) * scale,
                        lift: 26.0,
                        radius: (1.7, 2.5),
                        end_scale: 0.35,
                        max_age: (0.55, 0.85),
                        drag: (2.6, 3.4),
                        gravity: (210.0, 270.0),
                        wind: 0.20,
                        tail_rate: (7.2, 9.8),
                        color,
                        glow: (1.0, 1.0),
                        extra: 0.75,
                        crackle_chance: 0.0,
                    };
                    spawn_comet(&mut self.items, &mut rng, spec);
                }
            }
            // Classic Peony: lush radial burst with varied radial depth.
            _ => {
                let count = scaled_count(32.0, 16, scale);
                for i in 0..count {
                    let ang = base_angle
                        + (i as f32 / count as f32) * TAU
                        + rand_range(&mut rng, -0.18, 0.18);
                    let radial = rand_range(&mut rng, 0.20, 1.0).sqrt();
                    let color = color_for(&mut rng, i, pal_idx, 0.36);
                    let crackle_chance = if radial > 0.75 { 0.38 } else { 0.0 };
                    let spec = CometSpec {
                        origin: at,
                        angle: ang,
                        speed: (140.0 + 275.0 * radial) * scale,
                        lift: 40.0,
                        radius: (1.7, 2.8),
                        end_scale: 0.4,
                        max_age: (0.62, 0.98),
                        drag: (2.3, 3.1),
                        gravity: (235.0, 315.0),
                        wind: 0.20,
                        tail_rate: (6.0, 8.8),
                        color,
                        glow: (0.90, 1.15),
                        extra: 0.85,
                        crackle_chance,
                    };
                    spawn_comet(&mut self.items, &mut rng, spec);
                }
            }
        }

        // 3) Inner twinkling glitter stars.
        let stars = scaled_count(12.0, 6, scale);
        for i in 0..stars {
            let ang = rand01(&mut rng) * TAU;
            let spd = rand_range(&mut rng, 45.0, 170.0) * scale;
            let color = if i % 2 == 0 { pal.accent } else { pal.primary };
            let radius = rand_range(&mut rng, 4.2, 8.2);
            let pos = at
                + Vec2::new(
                    rand_range(&mut rng, -3.0, 3.0),
                    rand_range(&mut rng, -3.0, 3.0),
                );
            push_particle(
                &mut self.items,
                ClickParticle {
                    pos,
                    tail: pos,
                    vel: Vec2::new(ang.cos() * spd, ang.sin() * spd - 20.0),
                    radius,
                    end_radius: radius * 0.55,
                    rotation: rand01(&mut rng) * TAU,
                    rot_vel: rand_range(&mut rng, -3.5, 3.5),
                    max_age: rand_range(&mut rng, 0.50, 0.92),
                    drag: rand_range(&mut rng, 3.0, 4.2),
                    gravity: rand_range(&mut rng, 115.0, 175.0),
                    wind_factor: 0.28,
                    color,
                    seed: rand01(&mut rng) * 100.0,
                    glow: 1.15,
                    kind: CLICK_KIND_GLITTER,
                    ..ClickParticle::default()
                },
            );
        }

        let sound = with_sound.then(|| SoundEvent {
            kind: SoundEventKind::FireworkBurst,
            pitch_scale: rand_range(&mut rng, 0.88, 1.18),
            intensity: scale.clamp(0.6, 1.1),
        });
        self.rng = rng;
        (tint, sound)
    }

    fn spawn_snowflakes(
        &mut self,
        at: Vec2,
        scale: f32,
        tint: [f32; 3],
        tint_strength: f32,
        with_sound: bool,
    ) -> Option<SoundEvent> {
        let mut rng = self.rng;
        // 1) Crystalline frost ripple (skipped for the smaller Mixed burst).
        if scale >= 0.85 {
            push_particle(
                &mut self.items,
                ClickParticle {
                    pos: at,
                    tail: at,
                    radius: 6.0,
                    end_radius: rand_range(&mut rng, 48.0, 64.0) * scale,
                    rotation: rand01(&mut rng) * TAU,
                    max_age: 0.36,
                    color: [0.74, 0.92, 1.00],
                    seed: rand01(&mut rng) * 100.0,
                    glow: 0.95,
                    kind: CLICK_KIND_RING,
                    extra: 1.0,
                    ..ClickParticle::default()
                },
            );
        }

        // 2) Detailed six-armed crystals; every third is a larger hero flake.
        let flakes = scaled_count(18.0, 8, scale);
        let base_angle = rand01(&mut rng) * TAU;
        for i in 0..flakes {
            let ang =
                base_angle + (i as f32 / flakes as f32) * TAU + rand_range(&mut rng, -0.22, 0.22);
            let radial = rand_range(&mut rng, 0.18, 1.0).sqrt();
            let spd = (95.0 + 205.0 * radial) * scale;
            let hero = i % 3 == 0;
            let radius = if hero {
                rand_range(&mut rng, 8.6, 13.8)
            } else {
                rand_range(&mut rng, 4.8, 8.6)
            };
            let tilt_sign = if rand01(&mut rng) < 0.5 { -1.0 } else { 1.0 };
            let spin_sign = if rand01(&mut rng) < 0.5 { -1.0 } else { 1.0 };
            let pos = at
                + Vec2::new(
                    rand_range(&mut rng, -2.5, 2.5),
                    rand_range(&mut rng, -2.5, 2.5),
                );
            push_particle(
                &mut self.items,
                ClickParticle {
                    pos,
                    tail: pos,
                    vel: Vec2::new(
                        ang.cos() * spd,
                        ang.sin() * spd - rand_range(&mut rng, 28.0, 62.0),
                    ),
                    radius,
                    end_radius: radius * 0.92,
                    rotation: rand01(&mut rng) * TAU,
                    rot_vel: spin_sign * rand_range(&mut rng, 2.2, 5.8),
                    max_age: rand_range(&mut rng, 1.35, 2.30),
                    drag: rand_range(&mut rng, 3.0, 4.2),
                    gravity: rand_range(&mut rng, 46.0, 78.0),
                    wind_factor: rand_range(&mut rng, 0.55, 0.95),
                    tilt_angle: rand01(&mut rng) * TAU,
                    tilt_vel: tilt_sign * rand_range(&mut rng, 1.8, 4.4),
                    flutter_amp: rand_range(&mut rng, 16.0, 34.0),
                    flutter_freq: rand_range(&mut rng, 1.4, 2.6),
                    flutter_phase: rand01(&mut rng) * TAU,
                    color: tint,
                    seed: rand01(&mut rng) * 100.0,
                    glow: tint_strength,
                    kind: CLICK_KIND_SNOWFLAKE,
                    extra: if hero {
                        rand_range(&mut rng, 0.68, 0.98)
                    } else {
                        rand_range(&mut rng, 0.42, 0.92)
                    },
                    can_stick: true,
                    ..ClickParticle::default()
                },
            );
        }

        // 3) Diamond dust sparkles and soft frost mist puffs.
        let dust = scaled_count(15.0, 6, scale);
        for i in 0..dust {
            let ang = rand01(&mut rng) * TAU;
            let spd = rand_range(&mut rng, 40.0, 195.0) * scale;
            let sparkle = i % 2 == 0;
            let radius = if sparkle {
                rand_range(&mut rng, 3.4, 6.4)
            } else {
                rand_range(&mut rng, 4.2, 8.2)
            };
            let color = if sparkle {
                [0.86 + 0.14 * tint[0], 0.95 + 0.05 * tint[1], 1.0]
            } else {
                [0.88, 0.96, 1.0]
            };
            let pos = at
                + Vec2::new(
                    rand_range(&mut rng, -3.0, 3.0),
                    rand_range(&mut rng, -3.0, 3.0),
                );
            push_particle(
                &mut self.items,
                ClickParticle {
                    pos,
                    tail: pos,
                    vel: Vec2::new(
                        ang.cos() * spd,
                        ang.sin() * spd - rand_range(&mut rng, 15.0, 40.0),
                    ),
                    radius,
                    end_radius: radius * if sparkle { 0.50 } else { 1.35 },
                    rotation: rand01(&mut rng) * TAU,
                    rot_vel: rand_range(&mut rng, -2.5, 2.5),
                    max_age: if sparkle {
                        rand_range(&mut rng, 0.55, 1.15)
                    } else {
                        rand_range(&mut rng, 0.40, 0.85)
                    },
                    drag: rand_range(&mut rng, 3.6, 5.0),
                    gravity: rand_range(&mut rng, 22.0, 46.0),
                    wind_factor: 0.65,
                    color,
                    seed: rand01(&mut rng) * 100.0,
                    glow: if sparkle { 1.0 } else { 0.45 },
                    kind: CLICK_KIND_DUST,
                    extra: if sparkle { 0.0 } else { 1.0 },
                    ..ClickParticle::default()
                },
            );
        }

        let sound = with_sound.then(|| SoundEvent {
            kind: SoundEventKind::SnowBurst,
            pitch_scale: rand_range(&mut rng, 0.88, 1.18),
            intensity: scale.clamp(0.6, 1.1),
        });
        self.rng = rng;
        sound
    }
}

fn spawn_comet(items: &mut Vec<ClickParticle>, rng: &mut u32, spec: CometSpec) {
    let radius = rand_range(rng, spec.radius.0, spec.radius.1);
    let speed = spec.speed;
    push_particle(
        items,
        ClickParticle {
            pos: spec.origin,
            tail: spec.origin,
            vel: Vec2::new(
                spec.angle.cos() * speed,
                spec.angle.sin() * speed - spec.lift,
            ),
            radius,
            end_radius: radius * spec.end_scale,
            max_age: rand_range(rng, spec.max_age.0, spec.max_age.1),
            drag: rand_range(rng, spec.drag.0, spec.drag.1),
            gravity: rand_range(rng, spec.gravity.0, spec.gravity.1),
            wind_factor: spec.wind,
            tail_rate: rand_range(rng, spec.tail_rate.0, spec.tail_rate.1),
            color: spec.color,
            seed: rand01(rng) * 100.0,
            glow: rand_range(rng, spec.glow.0, spec.glow.1),
            kind: CLICK_KIND_COMET,
            extra: spec.extra,
            crackle_left: rand01(rng) < spec.crackle_chance,
            ..ClickParticle::default()
        },
    );
}

fn color_for(rng: &mut u32, idx: usize, pal_idx: usize, sec_prob: f32) -> [f32; 3] {
    let pal = FIREWORK_PALETTES[pal_idx];
    if pal.multicolor {
        return FIREWORK_RAINBOW[idx % FIREWORK_RAINBOW.len()];
    }
    let r = rand01(rng);
    if r < sec_prob {
        pal.secondary
    } else if r < sec_prob + 0.16 {
        pal.accent
    } else {
        pal.primary
    }
}

fn push_particle(items: &mut Vec<ClickParticle>, p: ClickParticle) {
    if items.len() < MAX_CLICK_PARTICLES {
        items.push(p);
        return;
    }
    let mut oldest = 0;
    let mut oldest_ratio = -1.0;
    for (i, cur) in items.iter().enumerate() {
        let ratio = cur.age / cur.max_age.max(0.01);
        if ratio > oldest_ratio {
            oldest_ratio = ratio;
            oldest = i;
        }
    }
    items[oldest] = p;
}

#[allow(clippy::too_many_arguments)]
fn gpu_instance(
    p: &ClickParticle,
    pos: Vec2,
    prev: Vec2,
    radius: f32,
    rotation: f32,
    alpha: f32,
    life: f32,
    tilt_cos: f32,
) -> GpuClickParticle {
    GpuClickParticle {
        pos: [pos.x, pos.y],
        prev_pos: [prev.x, prev.y],
        radius,
        rotation,
        alpha,
        kind: p.kind,
        color: p.color,
        life,
        seed: p.seed,
        glow: p.glow,
        tilt_cos,
        extra: p.extra,
    }
}

fn scaled_count(base: f32, min: usize, scale: f32) -> usize {
    ((base * scale).round() as usize).max(min)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = clamp01((x - edge0) / denom);
    t * t * (3.0 - 2.0 * t)
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn rand01(rng: &mut u32) -> f32 {
    *rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*rng >> 8) as f32 / 16_777_216.0
}

fn rand_range(rng: &mut u32, lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * rand01(rng)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WGSL: &str = include_str!("../shaders/click_particles.wgsl");

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            id: 1,
            name: "TEST".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            refresh_hz: 60.0,
        }
    }

    fn trigger(sim: &mut ClickEffectsSim, style: ClickEffectStyle) -> ClickBurstOutcome {
        sim.trigger(&monitor(), Vec2::new(900.0, 500.0), style, 1.0, true)
    }

    fn kind_counts(sim: &ClickEffectsSim) -> [usize; 5] {
        let mut counts = [0usize; 5];
        for p in &sim.items {
            counts[p.kind as usize] += 1;
        }
        counts
    }

    #[test]
    fn gpu_particle_is_64_bytes() {
        assert_eq!(std::mem::size_of::<GpuClickParticle>(), 64);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, pos), 0);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, prev_pos), 8);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, radius), 16);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, rotation), 20);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, alpha), 24);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, kind), 28);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, color), 32);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, life), 44);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, seed), 48);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, glow), 52);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, tilt_cos), 56);
        assert_eq!(std::mem::offset_of!(GpuClickParticle, extra), 60);
    }

    #[test]
    fn firework_archetypes_spawn_expected_counts() {
        // trigger() increments the burst counter first, so the first click is
        // archetype 1 (Chrysanthemum), then 2, 3, 0.
        let expected = [
            [28, 12, 1], // Chrysanthemum: 28 comets + 12 glitter + ring
            [31, 12, 1], // Star Crown: 18 outer + 13 inner
            [35, 12, 1], // Double Bloom: 21 outer + 14 inner
            [32, 12, 1], // Peony: 32 radial comets
        ];
        let mut sim = ClickEffectsSim::new();
        for (i, [comets, glitter, ring]) in expected.into_iter().enumerate() {
            trigger(&mut sim, ClickEffectStyle::Fireworks);
            let counts = kind_counts(&sim);
            assert_eq!(counts[0], comets, "archetype {i} comet count");
            assert_eq!(counts[1], glitter, "archetype {i} glitter count");
            assert_eq!(counts[2], ring, "archetype {i} ring count");
            assert_eq!(sim.items.len(), comets + glitter + ring);
            sim.items.clear();
        }
    }

    #[test]
    fn crackle_spawns_only_after_life_threshold() {
        let mut sim = ClickEffectsSim::new();
        sim.items.push(ClickParticle {
            pos: Vec2::new(500.0, 500.0),
            tail: Vec2::new(500.0, 500.0),
            vel: Vec2::new(30.0, -10.0),
            radius: 2.0,
            end_radius: 0.8,
            age: 0.0,
            max_age: 1.0,
            drag: 2.0,
            gravity: 100.0,
            tail_rate: 6.0,
            crackle_left: true,
            kind: CLICK_KIND_COMET,
            ..ClickParticle::default()
        });
        let before = kind_counts(&sim)[1];
        // `step` clamps dt to 0.1 s; six frames stay below life 0.64.
        for _ in 0..6 {
            sim.step(&monitor(), 0.1, 0.0, Vec2::ZERO, 0.0, &[], [0.0; 3], 0.0);
        }
        assert_eq!(kind_counts(&sim)[1], before, "no crackle before 0.64");
        sim.step(&monitor(), 0.1, 0.0, Vec2::ZERO, 0.0, &[], [0.0; 3], 0.0);
        let after = kind_counts(&sim)[1];
        assert!(
            after >= before + 3,
            "expected 3-4 crackle stars after life >= 0.64, got {after}"
        );
    }

    #[test]
    fn snowflake_style_produces_ring_flakes_and_dust() {
        let mut sim = ClickEffectsSim::new();
        let out = trigger(&mut sim, ClickEffectStyle::Snowflakes);
        assert_eq!(out.sound.map(|s| s.kind), Some(SoundEventKind::SnowBurst));
        let counts = kind_counts(&sim);
        assert_eq!(counts[2], 1, "frost ring");
        assert_eq!(counts[3], 18, "six-armed snowflakes");
        assert_eq!(counts[4], 15, "diamond dust");
        assert!(sim.items.iter().all(|p| p.kind != CLICK_KIND_COMET));
        assert!(
            sim.items
                .iter()
                .filter(|p| p.kind == CLICK_KIND_SNOWFLAKE)
                .all(|p| p.can_stick && p.radius > 0.0)
        );
    }

    #[test]
    fn mixed_style_combines_both_bursts() {
        let mut sim = ClickEffectsSim::new();
        let out = trigger(&mut sim, ClickEffectStyle::Mixed);
        assert_eq!(
            out.sound.map(|s| s.kind),
            Some(SoundEventKind::FireworkBurst)
        );
        let counts = kind_counts(&sim);
        assert_eq!(counts[2], 1, "firework flash only (frost ring too small)");
        assert!(counts[0] > 0 && counts[1] > 0, "firework comets+glitter");
        assert!(counts[3] > 0, "cooled snowflakes");
        assert!(counts[4] > 0, "diamond dust");
        // Mixed cools the firework tint onto the flakes.
        assert!(
            sim.items
                .iter()
                .filter(|p| p.kind == CLICK_KIND_SNOWFLAKE)
                .any(|p| p.glow > 0.0)
        );
    }

    #[test]
    fn snowflakes_deposit_on_drift_surface() {
        let mut sim = ClickEffectsSim::new();
        sim.items.push(ClickParticle {
            pos: Vec2::new(100.0, 199.0),
            tail: Vec2::new(100.0, 195.0),
            vel: Vec2::new(0.0, 50.0),
            radius: 6.0,
            age: 0.4,
            max_age: 2.0,
            drag: 0.1,
            gravity: 60.0,
            kind: CLICK_KIND_SNOWFLAKE,
            can_stick: true,
            ..ClickParticle::default()
        });
        let surfaces = [ClickDriftSurface {
            x0: 50.0,
            x1: 150.0,
            y: 200.0,
        }];
        let deposits = sim.step(
            &monitor(),
            0.05,
            0.0,
            Vec2::ZERO,
            0.0,
            &surfaces,
            [0.0; 3],
            0.0,
        );
        assert_eq!(deposits.len(), 1);
        assert!((deposits[0].x - 100.0).abs() < 0.001);
        assert_eq!(deposits[0].y, 200.0);
        assert!(deposits[0].amount > 0.0);
    }

    #[test]
    fn cap_is_enforced_and_oldest_evicted() {
        let mut sim = ClickEffectsSim::new();
        for _ in 0..40 {
            trigger(&mut sim, ClickEffectStyle::Fireworks);
            assert!(sim.items.len() <= MAX_CLICK_PARTICLES);
        }
        assert_eq!(sim.items.len(), MAX_CLICK_PARTICLES);

        // Age the buffer unevenly, then check that the most-elapsed particle is
        // the one replaced.
        for (i, p) in sim.items.iter_mut().enumerate() {
            p.age = i as f32 * 0.0005;
        }
        let oldest_before = sim
            .items
            .iter()
            .enumerate()
            .max_by(|a, b| {
                (a.1.age / a.1.max_age)
                    .partial_cmp(&(b.1.age / b.1.max_age))
                    .unwrap()
            })
            .map(|(i, _)| i)
            .unwrap();
        let marker = sim.items[oldest_before].seed;
        push_particle(
            &mut sim.items,
            ClickParticle {
                seed: -123.0,
                age: 0.0,
                max_age: 1000.0,
                ..ClickParticle::default()
            },
        );
        assert_eq!(sim.items.len(), MAX_CLICK_PARTICLES);
        assert!(
            !sim.items.iter().any(|p| p.seed == marker),
            "oldest particle should be evicted"
        );
        assert!(sim.items.iter().any(|p| p.seed == -123.0));
    }

    #[test]
    fn step_produces_finite_gpu_instances() {
        let mut sim = ClickEffectsSim::new();
        trigger(&mut sim, ClickEffectStyle::Mixed);
        for frame in 0..180 {
            sim.step(
                &monitor(),
                1.0 / 60.0,
                frame as f32 / 60.0,
                Vec2::new(35.0, 0.0),
                0.7,
                &[ClickDriftSurface {
                    x0: 0.0,
                    x1: 1920.0,
                    y: 900.0,
                }],
                [1.0, 0.8, 0.4],
                0.8,
            );
            assert!(sim.particles().len() <= MAX_CLICK_PARTICLES);
            for p in sim.particles() {
                for v in [
                    p.pos[0],
                    p.pos[1],
                    p.prev_pos[0],
                    p.prev_pos[1],
                    p.radius,
                    p.rotation,
                    p.alpha,
                    p.kind,
                    p.color[0],
                    p.color[1],
                    p.color[2],
                    p.life,
                    p.seed,
                    p.glow,
                    p.tilt_cos,
                    p.extra,
                ] {
                    assert!(v.is_finite(), "non-finite particle field: {v}");
                }
            }
        }
    }

    #[test]
    fn puff_decays_over_about_120ms() {
        let mut sim = ClickEffectsSim::new();
        let out = trigger(&mut sim, ClickEffectStyle::Fireworks);
        assert_eq!(out.puff_strength, 1.0);
        assert!(sim.puff().is_some());
        sim.step(&monitor(), 0.06, 0.0, Vec2::ZERO, 0.0, &[], [0.0; 3], 0.0);
        let mid = sim.puff().unwrap().strength;
        assert!((mid - 0.5).abs() < 0.01, "0.06 s should be ~0.5, got {mid}");
        sim.step(&monitor(), 0.07, 0.0, Vec2::ZERO, 0.0, &[], [0.0; 3], 0.0);
        assert!(sim.puff().is_none());
    }

    #[test]
    fn scale_is_clamped() {
        let mut sim = ClickEffectsSim::new();
        let out = sim.trigger(
            &monitor(),
            Vec2::new(10.0, 10.0),
            ClickEffectStyle::Fireworks,
            99.0,
            false,
        );
        assert!(out.sound.is_none());
        // First trigger is archetype 1 (Chrysanthemum), scale clamped to 2.0.
        assert_eq!(
            sim.items.len(),
            1 + scaled_count(28.0, 14, 2.0) + scaled_count(12.0, 6, 2.0)
        );
    }

    #[test]
    fn click_shader_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(WGSL)
            .unwrap_or_else(|e| panic!("WGSL parse failed:\n{}", e.emit_to_string(WGSL)));
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("WGSL validation failed: {e:?}"));
    }

    #[test]
    fn click_uniforms_match_shader_layout() {
        assert_eq!(std::mem::size_of::<ClickUniforms>(), 32);
        let module = naga::front::wgsl::parse_str(WGSL).unwrap();
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("ClickUniforms"))
            .unwrap();
        let naga::TypeInner::Struct { span, .. } = &ty.inner else {
            panic!("expected a ClickUniforms struct");
        };
        assert_eq!(*span as usize, std::mem::size_of::<ClickUniforms>());
    }
}
