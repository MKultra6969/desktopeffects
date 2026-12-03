//! CPU snowball pickup/throw physics: press the pickup button over a drift to
//! scoop a ball, flick the cursor (or hold and release) to throw it, and splat it
//! on ledges, window sides, or the floor.
//!
//! The module also owns the *interface* for real GPU drift mass edits. The
//! compute side lives in `ledge_sim.wgsl` (`cs_apply_snowball_impulses`, group 1)
//! and has to be wired in Wave 2 by:
//!   1. creating a `GpuSnowballImpulse` storage buffer (16 bytes/entry, max 16),
//!   2. creating a tiny `SnowballImpulseHeader` uniform (`{ count: u32, _pad: [u32; 3] }`),
//!   3. encoding `SnowballSim::impulses()` with `encode_gpu_impulses` and a
//!      `window_id -> ledge slot` resolver built from `LedgeStepOutput::gpu_windows`
//!      (match `crate::ledge::window_owner_id(window_id)` against each `owner_id`),
//!   4. dispatching `cs_apply_snowball_impulses` after the regular ledge `main`
//!      pass (same column/slot dispatch shape) with a pipeline layout that
//!      reuses the existing group-0 `snow-ledge-sim-bgl` plus a new group-1
//!      layout for the impulse storage/uniform,
//!   5. feeding `LedgeSnowSummary` back through `SnowPresenceCache` every few
//!      frames so scoops stop working on bare windows.
//!
//! shortcut: until that readback exists the scoop falls back to the geometric
//! ledge band; call `set_presence` once Wave 2 has real masses.

use bytemuck::{Pod, Zeroable};
use de_core::policy::is_own_overlay_class;
use de_core::types::{MonitorInfo, SoundEvent, SoundEventKind, WindowRect};
use glam::Vec2;

/// GPU sprite kinds understood by `snowball.wgsl`.
pub const SNOWBALL_KIND_BALL: u32 = 0;
pub const SNOWBALL_KIND_DUST: u32 = 1;
pub const SNOWBALL_KIND_SPLAT: u32 = 2;

pub const MAX_SNOWBALL_SPRITES: usize = 192;
/// Impulse events per frame consumed by `cs_apply_snowball_impulses`.
pub const MAX_SNOWBALL_IMPULSES: usize = 16;
/// `slot_idx` used for the floor ledge.
pub const FLOOR_LEDGE_SLOT: u32 = 255;
/// Ledge summary: one 32-bit column mask per slot (`256 * 4 = 1 KiB`).
pub const LEDGE_SUMMARY_SLOTS: usize = 256;
pub const LEDGE_SUMMARY_WORDS: usize = LEDGE_SUMMARY_SLOTS;

/// Snowball radius range, logical pixels.
pub const BALL_MIN_RADIUS_PX: f32 = 5.5;
pub const BALL_MAX_RADIUS_PX: f32 = 10.5;

const THROW_ARM_SECS: f32 = 0.06;
const THROW_MIN_SPEED: f32 = 720.0;
const THROW_COOLDOWN_SECS: f32 = 0.24;
const THROW_MIN_LAUNCH_SPEED: f32 = 900.0;
const THROW_MAX_LAUNCH_SPEED: f32 = 3000.0;
const BALL_RADIUS: f32 = 7.0;
const GRAVITY: f32 = 1900.0;
const MAX_FLYING: usize = 8;
const MAX_BURSTS: usize = 128;
const MAX_LIFETIME_SECS: f32 = 3.0;
const MAX_SOUND_EVENTS: usize = 24;
const BRUSH_SOUND_COOLDOWN_SECS: f32 = 0.185;

/// GPU sprite consumed by `snowball.wgsl`. Still exactly 32 bytes.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GpuSnowballSprite {
    pub pos: [f32; 2],
    pub size: f32,
    pub alpha: f32,
    pub kind: u32,
    pub seed: f32,
    /// Screen-space spin of the sprite (radians).
    pub rotation: f32,
    /// Speed stretch along the local X axis (`1.0` = round).
    pub stretch: f32,
}

/// GPU impulse applied to the 1D drift field. 16 bytes.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GpuSnowballImpulse {
    /// Ledge slot index; `255` (or `FLOOR_LEDGE_SLOT`) for the floor.
    pub slot_idx: u32,
    /// Monitor-local physical X of the edit.
    pub world_x: f32,
    /// Gaussian radius in physical pixels.
    pub radius_px: f32,
    /// Negative while scooping, positive while depositing.
    pub delta_mass: f32,
}

/// CPU-side mass edit. `window_id == None` targets the floor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnowballImpulse {
    pub window_id: Option<u64>,
    pub world_x_phys: f32,
    /// Physical pixels.
    pub radius_px: f32,
    /// Mass delta in physical pixels of drift height.
    pub delta_mass: f32,
}

/// Which surface a snowball struck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnowballHitKind {
    Top,
    Side,
    Bottom,
    Floor,
}

/// Hit record for icicle projectiles / sound / debris wiring in Wave 2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnowballHit {
    pub pos: Vec2,
    pub prev_pos: Vec2,
    pub vel: Vec2,
    /// Projectile radius in logical pixels (for icicle hit tests).
    pub radius: f32,
    pub window_id: Option<u64>,
    pub kind: SnowballHitKind,
}

/// Per-window snow presence used to stop scoops on bare windows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSnowPresence {
    pub window_id: u64,
    /// Approximate drift height in physical pixels.
    pub mass_px: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnowPresenceCache {
    entries: Vec<WindowSnowPresence>,
    /// When false the cache was never filled and the geometric band is used.
    authoritative: bool,
}

impl SnowPresenceCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.authoritative = false;
    }

    /// Marks the cache as authoritative once real readback data is available.
    pub fn set_entries(&mut self, entries: Vec<WindowSnowPresence>) {
        self.entries = entries;
        self.authoritative = true;
    }

    pub fn is_authoritative(&self) -> bool {
        self.authoritative
    }

    pub fn mass_px(&self, window_id: u64) -> Option<f32> {
        self.entries
            .iter()
            .find(|e| e.window_id == window_id)
            .map(|e| e.mass_px.max(0.0))
    }

    pub fn has_snow(&self, window_id: u64) -> Option<bool> {
        if !self.authoritative {
            return None;
        }
        Some(self.mass_px(window_id).is_some_and(|m| m >= 0.75))
    }
}

/// Reduced readback of `ledge_has_snow`: 256 slots x 32 column bits.
///
/// This mirrors the planned 1 KiB staging buffer. `from_words` is the entry
/// point for Wave 2 after `map_async`; `window_presence` converts it into the
/// cache the sim consumes by resolving window -> slot via `LedgeStepOutput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgeSnowSummary {
    words: [u32; LEDGE_SUMMARY_WORDS],
}

impl Default for LedgeSnowSummary {
    fn default() -> Self {
        Self {
            words: [0; LEDGE_SUMMARY_WORDS],
        }
    }
}

impl LedgeSnowSummary {
    pub fn from_words(words: [u32; LEDGE_SUMMARY_WORDS]) -> Self {
        Self { words }
    }

    pub fn words(&self) -> &[u32; LEDGE_SUMMARY_WORDS] {
        &self.words
    }

    pub fn clear(&mut self) {
        self.words = [0; LEDGE_SUMMARY_WORDS];
    }

    pub fn set_slot_any(&mut self, slot: usize) {
        if let Some(word) = self.words.get_mut(slot) {
            *word = u32::MAX;
        }
    }

    pub fn clear_slot(&mut self, slot: usize) {
        if let Some(word) = self.words.get_mut(slot) {
            *word = 0;
        }
    }

    pub fn set_column(&mut self, slot: usize, column: u32, has_snow: bool) {
        if let Some(word) = self.words.get_mut(slot) {
            let bit = 1u32 << (column & 31);
            if has_snow {
                *word |= bit;
            } else {
                *word &= !bit;
            }
        }
    }

    pub fn slot_has_any(&self, slot: usize) -> bool {
        self.words.get(slot).is_some_and(|w| *w != 0)
    }

    pub fn column_has_snow(&self, slot: usize, column: u32) -> bool {
        self.words
            .get(slot)
            .is_some_and(|w| (w & (1u32 << (column & 31))) != 0)
    }

    /// Resolve the summary into per-window presence for `SnowPresenceCache`.
    /// `slot_of` is expected to come from `LedgeStepOutput::gpu_windows`.
    pub fn window_presence(
        &self,
        windows: &[WindowRect],
        mut slot_of: impl FnMut(u64) -> Option<u32>,
    ) -> Vec<WindowSnowPresence> {
        let mut out = Vec::new();
        for w in windows {
            let Some(slot) = slot_of(w.id) else { continue };
            let has = self.slot_has_any(slot as usize);
            out.push(WindowSnowPresence {
                window_id: w.id,
                mass_px: if has { 1.0 } else { 0.0 },
            });
        }
        out
    }
}

/// Encode CPU impulse edits into the GPU layout. Windows that cannot be
/// resolved to a ledge slot are dropped; the floor always maps to slot 255.
pub fn encode_gpu_impulses(
    impulses: &[SnowballImpulse],
    mut slot_of: impl FnMut(u64) -> Option<u32>,
) -> Vec<GpuSnowballImpulse> {
    let mut out = Vec::with_capacity(impulses.len().min(MAX_SNOWBALL_IMPULSES));
    for imp in impulses.iter().take(MAX_SNOWBALL_IMPULSES) {
        let slot_idx = match imp.window_id {
            None => FLOOR_LEDGE_SLOT,
            Some(id) => match slot_of(id) {
                Some(slot) => slot,
                None => continue,
            },
        };
        out.push(GpuSnowballImpulse {
            slot_idx,
            world_x: imp.world_x_phys,
            radius_px: imp.radius_px,
            delta_mass: imp.delta_mass,
        });
    }
    out
}

/// Sound heuristic for drift sculpting readback (`SnowBrush`).
pub fn brush_sound_hint(removed_mass_px: f32, scale: f32) -> Option<SoundEvent> {
    let removed = removed_mass_px.max(0.0);
    if removed <= 5.0 * scale.max(0.25) {
        return None;
    }
    Some(SoundEvent {
        kind: SoundEventKind::SnowBrush,
        pitch_scale: 1.0,
        intensity: (removed / (28.0 * scale.max(0.25))).clamp(0.15, 1.0),
    })
}

struct HeldSnowball {
    pos: Vec2,
    amount: f32,
    /// 0..1 mass gathered from the drift; drives the final radius.
    scoop_mass: f32,
    age: f32,
    seed: f32,
    rotation: f32,
    ang_vel: f32,
}

struct FlyingSnowball {
    pos: Vec2,
    vel: Vec2,
    radius: f32,
    age: f32,
    trail: f32,
    seed: f32,
    rotation: f32,
    ang_vel: f32,
}

struct BurstSprite {
    pos: Vec2,
    vel: Vec2,
    size: f32,
    alpha: f32,
    life: f32,
    max_life: f32,
    kind: u32,
    seed: f32,
    gravity: f32,
    growth: f32,
}

#[derive(Clone, Copy)]
enum DriftTarget {
    Floor,
    Window(u64),
}

/// Per-monitor snowball interaction state.
pub struct SnowballSim {
    held: Option<HeldSnowball>,
    flying: Vec<FlyingSnowball>,
    bursts: Vec<BurstSprite>,
    sprites: Vec<GpuSnowballSprite>,
    impulses: Vec<SnowballImpulse>,
    hits: Vec<SnowballHit>,
    sounds: Vec<SoundEvent>,
    presence: Option<SnowPresenceCache>,
    cooldown: f32,
    brush_sound_cooldown: f32,
    rng: u32,
}

impl Default for SnowballSim {
    fn default() -> Self {
        Self::new()
    }
}

impl SnowballSim {
    pub fn new() -> Self {
        Self {
            held: None,
            flying: Vec::new(),
            bursts: Vec::new(),
            sprites: Vec::new(),
            impulses: Vec::new(),
            hits: Vec::new(),
            sounds: Vec::new(),
            presence: None,
            cooldown: 0.0,
            brush_sound_cooldown: 0.0,
            rng: 0x9E37_79B9,
        }
    }

    pub fn clear(&mut self) {
        self.held = None;
        self.flying.clear();
        self.bursts.clear();
        self.sprites.clear();
        self.impulses.clear();
        self.hits.clear();
        self.sounds.clear();
        self.cooldown = 0.0;
        self.brush_sound_cooldown = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.held.is_some() || !self.flying.is_empty() || !self.bursts.is_empty()
    }

    pub fn sprites(&self) -> &[GpuSnowballSprite] {
        &self.sprites
    }

    pub fn impulses(&self) -> &[SnowballImpulse] {
        &self.impulses
    }

    pub fn hits(&self) -> &[SnowballHit] {
        &self.hits
    }

    pub fn sound_events(&self) -> &[SoundEvent] {
        &self.sounds
    }

    pub fn take_impulses(&mut self) -> Vec<SnowballImpulse> {
        std::mem::take(&mut self.impulses)
    }

    pub fn take_hits(&mut self) -> Vec<SnowballHit> {
        std::mem::take(&mut self.hits)
    }

    pub fn take_sound_events(&mut self) -> Vec<SoundEvent> {
        std::mem::take(&mut self.sounds)
    }

    /// Feed real drift presence (Wave 2 readback). `None` keeps the geometric fallback.
    pub fn set_presence(&mut self, cache: Option<SnowPresenceCache>) {
        self.presence = cache;
    }

    /// Advances pickup, held-ball, projectile, and impact-burst physics.
    /// Cursor, windows, and monitor geometry are all in logical pixels.
    ///
    /// Kept for existing call sites; behaves like `step_with_release` with
    /// `release_pressed = false` and `left_down = false`.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        cursor: Vec2,
        cursor_vel: Vec2,
        dt: f32,
        pickup_pressed: bool,
        max_drift_px: f32,
        opacity: f32,
        enabled: bool,
    ) {
        self.step_with_release(
            monitor,
            windows,
            cursor,
            cursor_vel,
            dt,
            pickup_pressed,
            false,
            false,
            max_drift_px,
            opacity,
            enabled,
        );
    }

    /// Full control path: `release_pressed` throws a held ball on button-up,
    /// `left_down` suppresses brush sound while the pointer drags a window.
    #[allow(clippy::too_many_arguments)]
    pub fn step_with_release(
        &mut self,
        monitor: &MonitorInfo,
        windows: &[WindowRect],
        cursor: Vec2,
        cursor_vel: Vec2,
        dt: f32,
        pickup_pressed: bool,
        release_pressed: bool,
        left_down: bool,
        max_drift_px: f32,
        opacity: f32,
        enabled: bool,
    ) {
        if !enabled {
            self.clear();
            return;
        }

        let dt = dt.clamp(0.0, 0.1);
        self.cooldown = (self.cooldown - dt).max(0.0);
        self.brush_sound_cooldown = (self.brush_sound_cooldown - dt).max(0.0);
        self.impulses.clear();
        self.hits.clear();
        let speed = cursor_vel.length();

        if let Some(mut held) = self.held.take() {
            let target = cursor + Vec2::new(0.0, -(BALL_RADIUS * 0.55));
            let follow = 1.0 - (-dt * 26.0).exp();
            held.pos = held.pos.lerp(target, follow);
            held.amount = (held.amount + dt / 0.12).min(1.0);
            held.age += dt;
            held.rotation += held.ang_vel * dt;

            let mon_w = monitor.logical_width();
            let mon_h = monitor.logical_height();
            let left_monitor = cursor.x < -40.0
                || cursor.y < -40.0
                || cursor.x > mon_w + 40.0
                || cursor.y > mon_h + 40.0;

            let flick = held.age > THROW_ARM_SECS && speed > THROW_MIN_SPEED;
            let released = release_pressed && held.age > THROW_ARM_SECS;

            if left_monitor {
                self.cooldown = THROW_COOLDOWN_SECS;
            } else if flick || released {
                let launch = if flick {
                    cursor_vel * 1.2 + Vec2::new(0.0, -25.0)
                } else if speed > 60.0 {
                    cursor_vel * 1.35 + Vec2::new(0.0, -20.0)
                } else {
                    // Released without a flick: toss gently forward.
                    Vec2::new(0.0, -THROW_MIN_LAUNCH_SPEED * 0.55)
                };
                let launch = launch.clamp_length(THROW_MIN_LAUNCH_SPEED, THROW_MAX_LAUNCH_SPEED);
                if self.flying.len() < MAX_FLYING {
                    let radius = held_radius(held.scoop_mass, held.amount);
                    let spin_sign = if self.next_rand() < 0.5 { -1.0 } else { 1.0 };
                    let spin_rate = 4.0 + self.next_rand() * 5.0;
                    self.flying.push(FlyingSnowball {
                        pos: held.pos,
                        vel: launch,
                        radius,
                        age: 0.0,
                        trail: 0.0,
                        seed: held.seed,
                        rotation: held.rotation,
                        ang_vel: spin_sign * spin_rate,
                    });
                }
                self.cooldown = THROW_COOLDOWN_SECS;
            } else {
                self.held = Some(held);
            }
        }

        if pickup_pressed && self.held.is_none() && self.cooldown <= 0.0 {
            let over = over_drift_target(
                monitor,
                windows,
                cursor,
                max_drift_px,
                self.presence.as_ref(),
            );
            let inside = cursor.x >= -4.0
                && cursor.y >= -4.0
                && cursor.x <= monitor.logical_width() + 4.0
                && cursor.y <= monitor.logical_height() + 4.0;
            if let Some(target) = over.filter(|_| inside) {
                let seed = self.next_rand();
                let mass_norm = self.drift_mass_norm(max_drift_px, target).clamp(0.0, 1.0);
                if mass_norm > 0.02 {
                    let scoop_mass = mass_norm;
                    let amount = 0.0;
                    let radius = held_radius(scoop_mass, amount);
                    tracing::debug!(x = cursor.x, y = cursor.y, "Snowball scooped");
                    let scale = monitor.scale_factor.max(0.25);
                    let window_id = match target {
                        DriftTarget::Floor => None,
                        DriftTarget::Window(id) => Some(id),
                    };
                    self.impulses.push(SnowballImpulse {
                        window_id,
                        world_x_phys: cursor.x * scale,
                        radius_px: (radius * 0.9 * scale).max(2.0),
                        delta_mass: -radius * 0.55 * scale,
                    });
                    self.push_sound(SoundEvent {
                        kind: SoundEventKind::SnowBrush,
                        pitch_scale: 1.0,
                        intensity: (0.35 + 0.55 * mass_norm).clamp(0.0, 1.0),
                    });
                    self.held = Some(HeldSnowball {
                        pos: cursor,
                        amount,
                        scoop_mass,
                        age: 0.0,
                        seed,
                        rotation: self.next_rand() * std::f32::consts::TAU,
                        ang_vel: (self.next_rand() - 0.5) * 3.0,
                    });
                }
            }
        }

        // SnowBrush while sculpting/swiping through a drift (not while dragging).
        if self.held.is_none() && !left_down && speed > 150.0 && self.brush_sound_cooldown <= 0.0 {
            let over = over_drift_target(
                monitor,
                windows,
                cursor,
                max_drift_px,
                self.presence.as_ref(),
            );
            if over.is_some() {
                self.brush_sound_cooldown = BRUSH_SOUND_COOLDOWN_SECS;
                self.push_sound(SoundEvent {
                    kind: SoundEventKind::SnowBrush,
                    pitch_scale: 1.0,
                    intensity: (0.2 + speed / 2200.0).clamp(0.15, 1.0),
                });
            }
        }

        let mon_w = monitor.logical_width();
        let mon_h = monitor.logical_height();
        let mut i = 0;
        while i < self.flying.len() {
            let mut f = self.flying.swap_remove(i);
            f.age += dt;
            f.trail -= dt;
            f.vel.y += GRAVITY * dt;
            f.vel *= 1.0 - (0.16 * dt).min(0.2);
            let prev = f.pos;
            f.pos += f.vel * dt;
            f.rotation += f.ang_vel * dt;

            if let Some(hit) = window_surface_hit(monitor, windows, prev, f.pos, f.radius) {
                self.spawn_impact(hit.pos, f.vel, f.seed);
                self.hits.push(SnowballHit {
                    pos: hit.pos,
                    prev_pos: prev,
                    vel: f.vel,
                    radius: f.radius,
                    window_id: Some(hit.window_id),
                    kind: hit.kind,
                });
                let scale = monitor.scale_factor.max(0.25);
                self.impulses.push(SnowballImpulse {
                    window_id: Some(hit.window_id),
                    world_x_phys: hit.pos.x * scale,
                    radius_px: (f.radius * 1.6 * scale).max(4.0),
                    delta_mass: f.radius * 0.55 * scale,
                });
                self.push_sound(SoundEvent {
                    kind: SoundEventKind::SnowBurst,
                    pitch_scale: 1.0,
                    intensity: (f.vel.length() / 2400.0).clamp(0.35, 1.0),
                });
                continue;
            }
            if f.pos.y + f.radius >= mon_h {
                let contact = Vec2::new(f.pos.x.clamp(0.0, mon_w), mon_h - 2.0);
                self.spawn_impact(contact, f.vel, f.seed);
                self.hits.push(SnowballHit {
                    pos: contact,
                    prev_pos: prev,
                    vel: f.vel,
                    radius: f.radius,
                    window_id: None,
                    kind: SnowballHitKind::Floor,
                });
                let scale = monitor.scale_factor.max(0.25);
                self.impulses.push(SnowballImpulse {
                    window_id: None,
                    world_x_phys: contact.x * scale,
                    radius_px: (f.radius * 1.6 * scale).max(4.0),
                    delta_mass: f.radius * 0.55 * scale,
                });
                self.push_sound(SoundEvent {
                    kind: SoundEventKind::SnowBurst,
                    pitch_scale: 1.0,
                    intensity: (f.vel.length() / 2400.0).clamp(0.35, 1.0),
                });
                continue;
            }

            if f.pos.x < -80.0
                || f.pos.x > mon_w + 80.0
                || f.pos.y < -400.0
                || f.age > MAX_LIFETIME_SECS
            {
                continue;
            }

            if f.trail <= 0.0 && f.vel.length() > 300.0 {
                f.trail = 0.03;
                let jitter =
                    Vec2::new(self.next_rand() * 14.0 - 7.0, self.next_rand() * 14.0 - 7.0);
                let seed = self.next_rand();
                self.add_burst(BurstSprite {
                    pos: prev,
                    vel: jitter,
                    size: f.radius * 0.75,
                    alpha: 0.24,
                    life: 0.0,
                    max_life: 0.28,
                    kind: SNOWBALL_KIND_DUST,
                    seed,
                    gravity: 0.0,
                    growth: 0.5,
                });
            }

            self.flying.push(f);
            i += 1;
        }

        let mut b = 0;
        while b < self.bursts.len() {
            let burst = &mut self.bursts[b];
            burst.life += dt;
            if burst.life >= burst.max_life {
                self.bursts.swap_remove(b);
                continue;
            }
            if burst.kind == SNOWBALL_KIND_DUST {
                burst.vel.y += burst.gravity * dt;
                burst.vel *= 1.0 - (1.4 * dt).min(0.4);
                burst.pos += burst.vel * dt;
            }
            b += 1;
        }

        self.build_sprites(monitor.scale_factor.max(0.25), opacity);
    }

    fn drift_mass_norm(&self, max_drift_px: f32, target: DriftTarget) -> f32 {
        if let DriftTarget::Window(id) = target
            && let Some(cache) = &self.presence
            && let Some(mass) = cache.mass_px(id)
        {
            return (mass / 24.0).clamp(0.0, 1.0);
        }
        (max_drift_px / 24.0).clamp(0.25, 1.0)
    }

    fn push_sound(&mut self, event: SoundEvent) {
        if self.sounds.len() >= MAX_SOUND_EVENTS {
            self.sounds.remove(0);
        }
        self.sounds.push(event);
    }

    fn build_sprites(&mut self, scale: f32, opacity: f32) {
        self.sprites.clear();
        let opacity = opacity.clamp(0.0, 1.0);

        if let Some(held) = &self.held {
            let radius = held_radius(held.scoop_mass, held.amount);
            self.sprites.push(GpuSnowballSprite {
                pos: [held.pos.x * scale, held.pos.y * scale],
                size: radius * scale,
                alpha: opacity,
                kind: SNOWBALL_KIND_BALL,
                seed: held.seed,
                rotation: held.rotation,
                stretch: 1.0,
            });
        }

        for f in &self.flying {
            let speed_stretch = 1.0 + ((f.vel.length() - 900.0) / 2400.0).clamp(0.0, 0.45);
            self.sprites.push(GpuSnowballSprite {
                pos: [f.pos.x * scale, f.pos.y * scale],
                size: f.radius * scale,
                alpha: opacity,
                kind: SNOWBALL_KIND_BALL,
                seed: f.seed,
                rotation: f.rotation,
                stretch: speed_stretch,
            });
        }

        for burst in &self.bursts {
            if self.sprites.len() >= MAX_SNOWBALL_SPRITES {
                break;
            }
            let t = (burst.life / burst.max_life).clamp(0.0, 1.0);
            let alpha = if burst.kind == SNOWBALL_KIND_SPLAT {
                burst.alpha * (1.0 - t)
            } else {
                burst.alpha * (1.0 - t).powf(1.5)
            };
            self.sprites.push(GpuSnowballSprite {
                pos: [burst.pos.x * scale, burst.pos.y * scale],
                size: burst.size * (1.0 + burst.growth * t) * scale,
                alpha: alpha * opacity,
                kind: burst.kind,
                seed: burst.seed,
                rotation: burst.seed * std::f32::consts::TAU,
                stretch: 1.0,
            });
        }
    }

    fn spawn_impact(&mut self, pos: Vec2, hit_vel: Vec2, seed: f32) {
        self.add_burst(BurstSprite {
            pos,
            vel: Vec2::ZERO,
            size: 14.0,
            alpha: 0.55,
            life: 0.0,
            max_life: 0.42,
            kind: SNOWBALL_KIND_SPLAT,
            seed,
            gravity: 0.0,
            growth: 1.1,
        });

        let count = 10 + (self.rng as usize % 5);
        for _ in 0..count {
            let angle = self.next_rand() * std::f32::consts::TAU;
            let speed = 35.0 + self.next_rand() * 170.0;
            let spread = Vec2::new(angle.cos() * speed, angle.sin() * speed - 45.0);
            let size = 1.8 + self.next_rand() * 2.8;
            let max_life = 0.35 + self.next_rand() * 0.4;
            let seed = self.next_rand();
            self.add_burst(BurstSprite {
                pos,
                vel: spread + hit_vel * 0.05,
                size,
                alpha: 0.8,
                life: 0.0,
                max_life,
                kind: SNOWBALL_KIND_DUST,
                seed,
                gravity: 720.0,
                growth: 0.6,
            });
        }
    }

    fn add_burst(&mut self, burst: BurstSprite) {
        if self.bursts.len() < MAX_BURSTS {
            self.bursts.push(burst);
        }
    }

    fn next_rand(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.rng >> 8) as f32 / 16_777_216.0
    }
}

fn held_radius(scoop_mass: f32, amount: f32) -> f32 {
    let target =
        BALL_MIN_RADIUS_PX + (BALL_MAX_RADIUS_PX - BALL_MIN_RADIUS_PX) * scoop_mass.clamp(0.0, 1.0);
    BALL_MIN_RADIUS_PX + (target - BALL_MIN_RADIUS_PX) * amount.clamp(0.0, 1.0)
}

fn scene_window(w: &WindowRect) -> bool {
    !w.is_minimized
        && !w.is_on_other_desktop
        && w.width > 0
        && w.height > 0
        && !is_own_overlay_class(&w.app_class)
}

fn local_bounds(monitor: &MonitorInfo, w: &WindowRect) -> (f32, f32, f32, f32) {
    let left = (w.x - monitor.x) as f32;
    let top = (w.y - monitor.y) as f32;
    (left, top, left + w.width as f32, top + w.height as f32)
}

fn point_in_window(monitor: &MonitorInfo, w: &WindowRect, p: Vec2) -> bool {
    let (l, t, r, b) = local_bounds(monitor, w);
    p.x >= l && p.x < r && p.y >= t && p.y < b
}

fn occluded_by_higher(
    monitor: &MonitorInfo,
    windows: &[WindowRect],
    w: &WindowRect,
    p: Vec2,
) -> bool {
    windows.iter().any(|other| {
        other.id != w.id
            && other.z_order > w.z_order
            && scene_window(other)
            && point_in_window(monitor, other, p)
    })
}

fn presence_has_snow(presence: Option<&SnowPresenceCache>, window_id: u64) -> bool {
    match presence {
        Some(cache) => cache.has_snow(window_id).unwrap_or(true),
        None => true,
    }
}

fn over_drift_target(
    monitor: &MonitorInfo,
    windows: &[WindowRect],
    p: Vec2,
    max_drift_px: f32,
    presence: Option<&SnowPresenceCache>,
) -> Option<DriftTarget> {
    let band = max_drift_px.clamp(6.0, 48.0) + 6.0;
    let mon_h = monitor.logical_height();

    let covered = windows
        .iter()
        .filter(|w| !w.is_desktop_or_panel && scene_window(w))
        .any(|w| point_in_window(monitor, w, p));

    if !covered && p.y >= mon_h - band && p.y <= mon_h + 2.0 {
        return Some(DriftTarget::Floor);
    }

    for w in windows
        .iter()
        .filter(|w| !w.is_desktop_or_panel && scene_window(w))
    {
        let (left, top, right, _) = local_bounds(monitor, w);
        if p.x < left || p.x > right || p.y < top - band || p.y > top + 1.0 {
            continue;
        }
        if !presence_has_snow(presence, w.id) {
            continue;
        }
        if !occluded_by_higher(monitor, windows, w, p) {
            return Some(DriftTarget::Window(w.id));
        }
    }
    None
}

struct SurfaceHit {
    pos: Vec2,
    window_id: u64,
    kind: SnowballHitKind,
}

fn window_surface_hit(
    monitor: &MonitorInfo,
    windows: &[WindowRect],
    prev: Vec2,
    next: Vec2,
    radius: f32,
) -> Option<SurfaceHit> {
    let mut best: Option<(f32, SurfaceHit)> = None;

    for w in windows
        .iter()
        .filter(|w| !w.is_desktop_or_panel && scene_window(w))
    {
        let (left, top, right, bottom) = local_bounds(monitor, w);
        let mut candidates: [Option<(f32, Vec2, SnowballHitKind)>; 4] = [None; 4];

        // Top edge: falling flake crosses the lid.
        if next.y > prev.y {
            let span = next.y - prev.y;
            if span > 1e-4 && prev.y <= top && next.y >= top {
                let t = (top - prev.y) / span;
                if (0.0..=1.0).contains(&t) {
                    let x = prev.x + (next.x - prev.x) * t;
                    if x >= left - radius && x <= right + radius {
                        candidates[0] = Some((t, Vec2::new(x, top), SnowballHitKind::Top));
                    }
                }
            }
        }

        // Bottom edge: ball thrown upward hits the underside.
        if next.y < prev.y {
            let span = prev.y - next.y;
            if span > 1e-4 && prev.y >= bottom && next.y <= bottom {
                let t = (prev.y - bottom) / span;
                if (0.0..=1.0).contains(&t) {
                    let x = prev.x + (next.x - prev.x) * t;
                    if x >= left - radius && x <= right + radius {
                        candidates[1] = Some((t, Vec2::new(x, bottom), SnowballHitKind::Bottom));
                    }
                }
            }
        }

        // Side walls: only while the ball center is level with the window body.
        if (next.x - prev.x).abs() > 1e-4 && prev.y >= top && prev.y <= bottom {
            let dx = next.x - prev.x;
            let hit_side = |wall: f32| -> Option<(f32, Vec2, SnowballHitKind)> {
                let t = (wall - prev.x) / dx;
                if !(0.0..=1.0).contains(&t) {
                    return None;
                }
                let y = prev.y + (next.y - prev.y) * t;
                if y < top - radius || y > bottom + radius {
                    return None;
                }
                Some((t, Vec2::new(wall, y), SnowballHitKind::Side))
            };
            if prev.x < left && next.x >= left {
                candidates[2] = hit_side(left);
            } else if prev.x > right && next.x <= right {
                candidates[3] = hit_side(right);
            }
        }

        for candidate in candidates.into_iter().flatten() {
            let (t, pos, kind) = candidate;
            if occluded_by_higher(monitor, windows, w, pos) {
                continue;
            }
            let closest = match best {
                None => true,
                Some((best_t, _)) => t < best_t,
            };
            if closest {
                best = Some((
                    t,
                    SurfaceHit {
                        pos,
                        window_id: w.id,
                        kind,
                    },
                ));
            }
        }
    }

    best.map(|(_, hit)| hit)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn window() -> WindowRect {
        WindowRect {
            id: 7,
            x: 100,
            y: 300,
            width: 900,
            height: 600,
            z_order: 1,
            app_class: "test".into(),
            ..Default::default()
        }
    }

    fn hover_on_ledge(sim: &mut SnowballSim, cursor_vel: Vec2, frames: usize) {
        for _ in 0..frames {
            sim.step(
                &monitor(),
                &[window()],
                Vec2::new(400.0, 296.0),
                cursor_vel,
                0.016,
                false,
                30.0,
                1.0,
                true,
            );
        }
    }

    fn scoop_on_ledge(sim: &mut SnowballSim) {
        sim.step(
            &monitor(),
            &[window()],
            Vec2::new(400.0, 296.0),
            Vec2::ZERO,
            0.016,
            true,
            30.0,
            1.0,
            true,
        );
    }

    #[test]
    fn hovering_alone_does_not_scoop() {
        let mut sim = SnowballSim::new();
        hover_on_ledge(&mut sim, Vec2::ZERO, 30);
        assert!(sim.held.is_none());
    }

    #[test]
    fn pickup_press_on_ledge_scoops_a_snowball() {
        let mut sim = SnowballSim::new();
        scoop_on_ledge(&mut sim);
        assert!(sim.held.is_some());
        assert_eq!(sim.sprites().len(), 1);
        assert_eq!(sim.sprites()[0].kind, SNOWBALL_KIND_BALL);
        assert!(!sim.impulses().is_empty());
        assert!(sim.impulses()[0].delta_mass < 0.0);
        assert!(
            sim.sound_events()
                .iter()
                .any(|e| e.kind == SoundEventKind::SnowBrush)
        );
    }

    #[test]
    fn pickup_press_away_from_drift_does_nothing() {
        let mut sim = SnowballSim::new();
        sim.step(
            &monitor(),
            &[window()],
            Vec2::new(400.0, 500.0),
            Vec2::ZERO,
            0.016,
            true,
            30.0,
            1.0,
            true,
        );
        assert!(sim.held.is_none());
    }

    #[test]
    fn fast_flick_throws_and_flight_splats_on_ledge() {
        let mut sim = SnowballSim::new();
        scoop_on_ledge(&mut sim);
        assert!(sim.held.is_some());
        hover_on_ledge(&mut sim, Vec2::ZERO, 6);

        sim.step(
            &monitor(),
            &[window()],
            Vec2::new(420.0, 296.0),
            Vec2::new(1600.0, 0.0),
            0.016,
            false,
            30.0,
            1.0,
            true,
        );
        assert!(sim.held.is_none());
        assert_eq!(sim.flying.len(), 1);

        for _ in 0..120 {
            sim.step(
                &monitor(),
                &[window()],
                Vec2::new(420.0, 296.0),
                Vec2::ZERO,
                0.016,
                false,
                30.0,
                1.0,
                true,
            );
            if sim.flying.is_empty() {
                break;
            }
        }
        assert!(sim.flying.is_empty());
        assert!(sim.bursts.iter().any(|b| b.kind == SNOWBALL_KIND_SPLAT));
        assert!(sim.hits().iter().any(|h| h.radius > 0.0));
        assert!(
            sim.sound_events()
                .iter()
                .any(|e| e.kind == SoundEventKind::SnowBurst)
        );
    }

    #[test]
    fn floor_drift_and_occlusion_rules_apply() {
        let mut sim = SnowballSim::new();
        sim.step(
            &monitor(),
            &[],
            Vec2::new(500.0, 1072.0),
            Vec2::ZERO,
            0.016,
            true,
            30.0,
            1.0,
            true,
        );
        assert!(sim.held.is_some());

        let mut blocked = SnowballSim::new();
        let cover = WindowRect {
            id: 8,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            z_order: 9,
            app_class: "cover".into(),
            ..Default::default()
        };
        blocked.step(
            &monitor(),
            std::slice::from_ref(&cover),
            Vec2::new(500.0, 1072.0),
            Vec2::ZERO,
            0.016,
            true,
            30.0,
            1.0,
            true,
        );
        assert!(blocked.held.is_none());
    }

    #[test]
    fn disabling_snow_clears_everything() {
        let mut sim = SnowballSim::new();
        scoop_on_ledge(&mut sim);
        sim.step(
            &monitor(),
            &[window()],
            Vec2::new(420.0, 296.0),
            Vec2::ZERO,
            0.016,
            false,
            30.0,
            1.0,
            false,
        );
        assert!(!sim.is_active());
        assert!(sim.sprites().is_empty());
    }

    #[test]
    fn released_hold_throws_forward_without_flick() {
        let mut sim = SnowballSim::new();
        scoop_on_ledge(&mut sim);
        // Let the ball grow, then release at rest.
        hover_on_ledge(&mut sim, Vec2::ZERO, 30);
        sim.step_with_release(
            &monitor(),
            &[window()],
            Vec2::new(400.0, 296.0),
            Vec2::ZERO,
            0.016,
            false,
            true,
            false,
            30.0,
            1.0,
            true,
        );
        assert!(sim.held.is_none());
        assert_eq!(sim.flying.len(), 1);
        assert!(sim.flying[0].vel.y < -100.0);
    }

    #[test]
    fn snowball_radius_stays_within_mass_range_and_stretches() {
        let mut sim = SnowballSim::new();
        scoop_on_ledge(&mut sim);
        hover_on_ledge(&mut sim, Vec2::ZERO, 30);
        let held = sim.held.as_ref().unwrap();
        let radius = held_radius(held.scoop_mass, held.amount);
        assert!((BALL_MIN_RADIUS_PX..=BALL_MAX_RADIUS_PX).contains(&radius));
        assert_eq!(held_radius(1.0, 0.0), BALL_MIN_RADIUS_PX);
        assert!(held_radius(0.2, 1.0) < held_radius(1.0, 1.0));
        assert_eq!(held_radius(1.0, 1.0), BALL_MAX_RADIUS_PX);

        sim.step(
            &monitor(),
            &[window()],
            Vec2::new(420.0, 296.0),
            Vec2::new(2400.0, 0.0),
            0.016,
            false,
            30.0,
            1.0,
            true,
        );
        assert_eq!(sim.flying.len(), 1);
        assert!(sim.flying[0].ang_vel.abs() >= 4.0);
        let flying = sim.sprites().iter().find(|s| s.kind == SNOWBALL_KIND_BALL);
        assert!(flying.is_some_and(|s| s.stretch > 1.0));
    }

    #[test]
    fn side_collision_respects_topmost_window() {
        let rear = window();
        // A ball entering from the left must stop on the foreground window's
        // side instead of landing on the rear window's occluded top edge.
        let front = WindowRect {
            id: 9,
            x: 700,
            y: 250,
            width: 200,
            height: 400,
            z_order: 5,
            app_class: "front".into(),
            ..Default::default()
        };
        let hit = window_surface_hit(
            &monitor(),
            &[rear.clone(), front.clone()],
            Vec2::new(650.0, 295.0),
            Vec2::new(800.0, 305.0),
            6.0,
        );
        assert!(hit.is_some_and(|h| h.window_id == 9 && h.kind == SnowballHitKind::Side));

        // Without the foreground window the rear top edge is reachable.
        let hit_rear = window_surface_hit(
            &monitor(),
            std::slice::from_ref(&rear),
            Vec2::new(650.0, 295.0),
            Vec2::new(800.0, 305.0),
            6.0,
        );
        assert!(hit_rear.is_some_and(|h| h.window_id == 7 && h.kind == SnowballHitKind::Top));
    }

    #[test]
    fn presence_cache_blocks_bare_window_scoops() {
        let mut sim = SnowballSim::new();
        let mut cache = SnowPresenceCache::new();
        cache.set_entries(vec![WindowSnowPresence {
            window_id: 7,
            mass_px: 0.0,
        }]);
        sim.set_presence(Some(cache));
        scoop_on_ledge(&mut sim);
        assert!(sim.held.is_none());

        let mut with_snow = SnowPresenceCache::new();
        with_snow.set_entries(vec![WindowSnowPresence {
            window_id: 7,
            mass_px: 20.0,
        }]);
        sim.set_presence(Some(with_snow));
        scoop_on_ledge(&mut sim);
        assert!(sim.held.is_some());
    }

    #[test]
    fn impulse_encoding_resolves_slots_and_floor() {
        let impulses = vec![
            SnowballImpulse {
                window_id: Some(7),
                world_x_phys: 420.0,
                radius_px: 10.0,
                delta_mass: -4.0,
            },
            SnowballImpulse {
                window_id: None,
                world_x_phys: 500.0,
                radius_px: 12.0,
                delta_mass: 3.0,
            },
            SnowballImpulse {
                window_id: Some(99),
                world_x_phys: 1.0,
                radius_px: 1.0,
                delta_mass: 0.0,
            },
        ];
        let gpu = encode_gpu_impulses(&impulses, |id| if id == 7 { Some(3) } else { None });
        assert_eq!(gpu.len(), 2);
        assert_eq!(gpu[0].slot_idx, 3);
        assert_eq!(gpu[1].slot_idx, FLOOR_LEDGE_SLOT);
        assert_eq!(std::mem::size_of::<GpuSnowballImpulse>(), 16);
    }

    #[test]
    fn ledge_summary_bitset_and_window_presence() {
        let mut summary = LedgeSnowSummary::default();
        assert!(!summary.slot_has_any(3));
        summary.set_column(3, 40, true);
        assert!(summary.slot_has_any(3));
        assert!(summary.column_has_snow(3, 40));
        assert!(summary.column_has_snow(3, 8), "column 40 shares word bit 8");
        assert!(!summary.column_has_snow(3, 9));

        let presence =
            summary.window_presence(&[window()], |id| if id == 7 { Some(3) } else { None });
        assert_eq!(presence.len(), 1);
        assert_eq!(presence[0].window_id, 7);
        assert!(presence[0].mass_px > 0.0);
    }

    #[test]
    fn brush_sound_hint_thresholds() {
        assert!(brush_sound_hint(0.5, 1.0).is_none());
        let ev = brush_sound_hint(20.0, 1.0).unwrap();
        assert_eq!(ev.kind, SoundEventKind::SnowBrush);
        assert!(ev.intensity > 0.0 && ev.intensity <= 1.0);
    }
}
