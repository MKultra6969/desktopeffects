//! CPU snowball pickup/throw physics: press the pickup button over a drift to
//! scoop a ball, flick the cursor to throw it, and splat it on ledges or the floor.
//!
//! shortcut: pickup uses the geometric ledge band instead of reading GPU drift mass,
//! so scoops do not shrink the rendered drift; add a scoop uniform/readback if needed.

use bytemuck::{Pod, Zeroable};
use de_core::policy::is_own_overlay_class;
use de_core::types::{MonitorInfo, WindowRect};
use glam::Vec2;

/// GPU sprite kinds understood by `snowball.wgsl`.
pub const SNOWBALL_KIND_BALL: u32 = 0;
pub const SNOWBALL_KIND_DUST: u32 = 1;
pub const SNOWBALL_KIND_SPLAT: u32 = 2;

pub const MAX_SNOWBALL_SPRITES: usize = 192;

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

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default, PartialEq)]
pub struct GpuSnowballSprite {
    pub pos: [f32; 2],
    pub size: f32,
    pub alpha: f32,
    pub kind: u32,
    pub seed: f32,
    pub _pad: [f32; 2],
}

struct HeldSnowball {
    pos: Vec2,
    amount: f32,
    age: f32,
    seed: f32,
}

struct FlyingSnowball {
    pos: Vec2,
    vel: Vec2,
    radius: f32,
    age: f32,
    trail: f32,
    seed: f32,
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

/// Per-monitor snowball interaction state.
pub struct SnowballSim {
    held: Option<HeldSnowball>,
    flying: Vec<FlyingSnowball>,
    bursts: Vec<BurstSprite>,
    sprites: Vec<GpuSnowballSprite>,
    cooldown: f32,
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
            cooldown: 0.0,
            rng: 0x9E37_79B9,
        }
    }

    pub fn clear(&mut self) {
        self.held = None;
        self.flying.clear();
        self.bursts.clear();
        self.sprites.clear();
        self.cooldown = 0.0;
    }

    pub fn is_active(&self) -> bool {
        self.held.is_some() || !self.flying.is_empty() || !self.bursts.is_empty()
    }

    pub fn sprites(&self) -> &[GpuSnowballSprite] {
        &self.sprites
    }

    /// Advances pickup, held-ball, projectile, and impact-burst physics.
    /// Cursor, windows, and monitor geometry are all in logical pixels.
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
        if !enabled {
            self.clear();
            return;
        }

        let dt = dt.clamp(0.0, 0.1);
        self.cooldown = (self.cooldown - dt).max(0.0);
        let speed = cursor_vel.length();

        if let Some(mut held) = self.held.take() {
            let target = cursor + Vec2::new(0.0, -(BALL_RADIUS * 0.55));
            let follow = 1.0 - (-dt * 26.0).exp();
            held.pos = held.pos.lerp(target, follow);
            held.amount = (held.amount + dt / 0.12).min(1.0);
            held.age += dt;

            let mon_w = monitor.logical_width();
            let mon_h = monitor.logical_height();
            let left_monitor = cursor.x < -40.0
                || cursor.y < -40.0
                || cursor.x > mon_w + 40.0
                || cursor.y > mon_h + 40.0;

            if left_monitor {
                self.cooldown = THROW_COOLDOWN_SECS;
            } else if held.age > THROW_ARM_SECS && speed > THROW_MIN_SPEED {
                let launch = (cursor_vel * 1.2 + Vec2::new(0.0, -25.0))
                    .clamp_length(THROW_MIN_LAUNCH_SPEED, THROW_MAX_LAUNCH_SPEED);
                if self.flying.len() < MAX_FLYING {
                    self.flying.push(FlyingSnowball {
                        pos: held.pos,
                        vel: launch,
                        radius: BALL_RADIUS + 1.0 * held.amount,
                        age: 0.0,
                        trail: 0.0,
                        seed: held.seed,
                    });
                }
                self.cooldown = THROW_COOLDOWN_SECS;
            } else {
                self.held = Some(held);
            }
        }

        if pickup_pressed && self.held.is_none() && self.cooldown <= 0.0 {
            let over = over_drift(monitor, windows, cursor, max_drift_px);
            let inside = cursor.x >= -4.0
                && cursor.y >= -4.0
                && cursor.x <= monitor.logical_width() + 4.0
                && cursor.y <= monitor.logical_height() + 4.0;
            if over && inside {
                let seed = self.next_rand();
                tracing::debug!(x = cursor.x, y = cursor.y, "Snowball scooped");
                self.held = Some(HeldSnowball {
                    pos: cursor,
                    amount: 0.0,
                    age: 0.0,
                    seed,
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

            if let Some(hit) = window_top_hit(monitor, windows, prev, f.pos, f.radius) {
                self.spawn_impact(hit, f.vel, f.seed);
                continue;
            }
            if f.pos.y + f.radius >= mon_h {
                self.spawn_impact(
                    Vec2::new(f.pos.x.clamp(0.0, mon_w), mon_h - 2.0),
                    f.vel,
                    f.seed,
                );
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

    fn build_sprites(&mut self, scale: f32, opacity: f32) {
        self.sprites.clear();
        let opacity = opacity.clamp(0.0, 1.0);

        if let Some(held) = &self.held {
            let radius = BALL_RADIUS + held.amount;
            self.sprites.push(GpuSnowballSprite {
                pos: [held.pos.x * scale, held.pos.y * scale],
                size: radius * scale,
                alpha: opacity,
                kind: SNOWBALL_KIND_BALL,
                seed: held.seed,
                ..Default::default()
            });
        }

        for f in &self.flying {
            self.sprites.push(GpuSnowballSprite {
                pos: [f.pos.x * scale, f.pos.y * scale],
                size: f.radius * scale,
                alpha: opacity,
                kind: SNOWBALL_KIND_BALL,
                seed: f.seed,
                ..Default::default()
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
                ..Default::default()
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

fn over_drift(monitor: &MonitorInfo, windows: &[WindowRect], p: Vec2, max_drift_px: f32) -> bool {
    let band = max_drift_px.clamp(6.0, 48.0) + 6.0;
    let mon_h = monitor.logical_height();

    let covered = windows
        .iter()
        .filter(|w| !w.is_desktop_or_panel && scene_window(w))
        .any(|w| point_in_window(monitor, w, p));

    if !covered && p.y >= mon_h - band && p.y <= mon_h + 2.0 {
        return true;
    }

    for w in windows
        .iter()
        .filter(|w| !w.is_desktop_or_panel && scene_window(w))
    {
        let (left, top, right, _) = local_bounds(monitor, w);
        if p.x < left || p.x > right || p.y < top - band || p.y > top + 1.0 {
            continue;
        }
        let occluded = windows.iter().any(|other| {
            other != w
                && other.z_order > w.z_order
                && scene_window(other)
                && point_in_window(monitor, other, p)
        });
        if !occluded {
            return true;
        }
    }
    false
}

/// Sweeps the ball center against visible window top ledges, returning the contact point.
fn window_top_hit(
    monitor: &MonitorInfo,
    windows: &[WindowRect],
    prev: Vec2,
    next: Vec2,
    radius: f32,
) -> Option<Vec2> {
    if next.y <= prev.y {
        return None;
    }
    let mut best: Option<(f32, Vec2)> = None;
    for w in windows
        .iter()
        .filter(|w| !w.is_desktop_or_panel && scene_window(w))
    {
        let (left, top, right, _) = local_bounds(monitor, w);
        let contact = top;
        if prev.y > contact || next.y < contact {
            continue;
        }
        let span = next.y - prev.y;
        if span <= 1e-4 {
            continue;
        }
        let t = (contact - prev.y) / span;
        if !(0.0..=1.0).contains(&t) {
            continue;
        }
        let x = prev.x + (next.x - prev.x) * t;
        if x < left - radius || x > right + radius {
            continue;
        }
        if best.is_none_or(|(best_t, _)| t < best_t) {
            best = Some((t, Vec2::new(x, contact)));
        }
    }
    best.map(|(_, p)| p)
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
}
