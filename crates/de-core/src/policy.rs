//! Deterministic runtime policy state machine: fullscreen rules, battery saver,
//! cursor velocity computation, and window Z-order visibility inspection.

use crate::config::{Config, FullscreenAction, PerformanceConfig};
use crate::math::RectI32;
use crate::presets::PresetKind;
use crate::types::{CursorState, WindowRect};

/// Outcome of a battery-state transition on the active preset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatteryTransition {
    None,
    SwitchedToBattery {
        preset: PresetKind,
        should_notify: bool,
    },
    RestoredAc {
        preset: PresetKind,
    },
}

/// Effective execution policy derived from user pause, fullscreen windows, and battery state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveExecutionPolicy {
    pub paused: bool,
    pub fullscreen_paused_by: Option<String>,
    pub fullscreen_fps_cap_override: Option<u32>,
    pub effective_preset: PresetKind,
}

/// Stateful controller tracking user pause, screen lock, fullscreen triggers, and AC/battery preset switching.
#[derive(Debug, Default)]
pub struct RuntimePolicyController {
    user_paused: bool,
    screen_locked: bool,
    on_battery: bool,
    saved_ac_preset: Option<PresetKind>,
    last_fullscreen_app: Option<String>,
}

impl RuntimePolicyController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_user_paused(&mut self, paused: bool) {
        self.user_paused = paused;
    }

    pub fn toggle_user_paused(&mut self) -> bool {
        self.user_paused = !self.user_paused;
        self.user_paused
    }

    pub fn is_user_paused(&self) -> bool {
        self.user_paused
    }

    pub fn set_screen_locked(&mut self, locked: bool) {
        self.screen_locked = locked;
    }

    pub fn is_screen_locked(&self) -> bool {
        self.screen_locked
    }

    pub fn is_on_battery(&self) -> bool {
        self.on_battery
    }

    /// Applies an AC/battery power transition and updates `config` when battery saver is enabled.
    pub fn handle_battery_change(
        &mut self,
        on_battery: bool,
        config: &mut Config,
    ) -> BatteryTransition {
        if self.on_battery == on_battery {
            return BatteryTransition::None;
        }
        self.on_battery = on_battery;

        if !config.performance.battery_saver_enabled {
            return BatteryTransition::None;
        }

        if on_battery {
            let target = config.performance.battery_preset;
            if config.active_preset != target {
                self.saved_ac_preset = Some(config.active_preset);
                config.apply_preset(target);
                return BatteryTransition::SwitchedToBattery {
                    preset: target,
                    should_notify: config.performance.battery_notify,
                };
            }
            BatteryTransition::None
        } else if let Some(prev) = self.saved_ac_preset.take() {
            config.apply_preset(prev);
            BatteryTransition::RestoredAc { preset: prev }
        } else {
            BatteryTransition::None
        }
    }

    /// Evaluates active windows and current config to produce effective pause/FPS policy.
    pub fn evaluate(
        &mut self,
        windows: &[WindowRect],
        config: &Config,
    ) -> EffectiveExecutionPolicy {
        let fullscreen_app = find_fullscreen_trigger(windows, &config.performance);
        self.last_fullscreen_app = fullscreen_app.clone();

        let (fs_paused, fs_fps_override, paused_by) =
            match (fullscreen_app, config.performance.fullscreen_action) {
                (Some(app), FullscreenAction::Pause) => (true, None, Some(app)),
                (Some(app), FullscreenAction::ReduceFps(fps)) => {
                    (false, Some(fps.max(1)), Some(app))
                }
                (_, FullscreenAction::Ignore) | (None, _) => (false, None, None),
            };

        let lock_paused = self.screen_locked && config.performance.pause_on_screen_lock;

        EffectiveExecutionPolicy {
            paused: self.user_paused || lock_paused || fs_paused,
            fullscreen_paused_by: paused_by,
            fullscreen_fps_cap_override: fs_fps_override,
            effective_preset: config.active_preset,
        }
    }
}

/// Returns true if `app_class` belongs to `desktopeffects`'s own overlay windows.
pub fn is_own_overlay_class(app_class: &str) -> bool {
    let lower = app_class.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "desktopeffects"
            | "org.desktopeffects.overlay"
            | "org.desktopeffects.desktopeffects"
            | "desktopeffects.app"
    )
}

fn matches_rule_list(app_class: &str, list: &[String]) -> bool {
    let needle = app_class.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    list.iter()
        .any(|entry| entry.trim().eq_ignore_ascii_case(&needle))
}

/// Finds the topmost visible non-blacklisted window triggering fullscreen rules.
pub fn find_fullscreen_trigger(windows: &[WindowRect], perf: &PerformanceConfig) -> Option<String> {
    if perf.fullscreen_action == FullscreenAction::Ignore {
        return None;
    }

    windows
        .iter()
        .filter(|w| {
            !w.is_minimized
                && !w.is_on_other_desktop
                && !w.is_desktop_or_panel
                && w.width > 0
                && w.height > 0
        })
        .filter(|w| !is_own_overlay_class(&w.app_class))
        .filter(|w| !matches_rule_list(&w.app_class, &perf.fullscreen_blacklist))
        .filter(|w| w.is_fullscreen || matches_rule_list(&w.app_class, &perf.fullscreen_whitelist))
        .max_by_key(|w| w.z_order)
        .map(|w| w.app_class.clone())
}

/// Returns the topmost visible window covering `(x, y)` according to `z_order`.
pub fn topmost_window_at(windows: &[WindowRect], x: i32, y: i32) -> Option<&WindowRect> {
    windows
        .iter()
        .filter(|w| {
            !w.is_minimized && !w.is_on_other_desktop && !is_own_overlay_class(&w.app_class)
        })
        .filter(|w| {
            x >= w.x
                && y >= w.y
                && (x as i64) < (w.x as i64 + w.width as i64)
                && (y as i64) < (w.y as i64 + w.height as i64)
        })
        .max_by_key(|w| w.z_order)
}

/// Computes horizontal visible segments `[x_start, x_end)` of a window's top edge
/// after subtracting all higher-Z-order occluding windows.
pub fn visible_top_edge_segments(windows: &[WindowRect], target: &WindowRect) -> Vec<(i32, i32)> {
    if target.is_minimized || target.is_on_other_desktop || target.width == 0 || target.height == 0
    {
        return Vec::new();
    }

    let edge_y = target.y;
    let start_x = target.x;
    let end_x = (target.x as i64 + target.width as i64).min(i64::from(i32::MAX)) as i32;
    let mut visible = vec![(start_x, end_x)];

    for other in windows {
        if other.id == target.id
            || other.is_minimized
            || other.is_on_other_desktop
            || other.z_order <= target.z_order
            || is_own_overlay_class(&other.app_class)
            || other.width == 0
            || other.height == 0
        {
            continue;
        }

        let other_rect = RectI32::new(other.x, other.y, other.width, other.height);
        if edge_y < other_rect.y || i64::from(edge_y) >= other_rect.bottom() {
            continue;
        }

        let occ_start = other_rect.x;
        let occ_end = other_rect.right().min(i64::from(i32::MAX)) as i32;

        let mut next = Vec::with_capacity(visible.len());
        for (seg_start, seg_end) in visible {
            if occ_end <= seg_start || occ_start >= seg_end {
                next.push((seg_start, seg_end));
            } else {
                if occ_start > seg_start {
                    next.push((seg_start, occ_start));
                }
                if occ_end < seg_end {
                    next.push((occ_end, seg_end));
                }
            }
        }
        visible = next;
        if visible.is_empty() {
            break;
        }
    }

    visible
}

/// Computes smoothed cursor state with instantaneous velocity in logical pixels/sec.
pub fn update_cursor_velocity(
    prev: CursorState,
    new_x: f32,
    new_y: f32,
    dt_secs: f32,
) -> CursorState {
    if !dt_secs.is_finite() || dt_secs <= 1e-5 {
        return CursorState {
            x: new_x,
            y: new_y,
            vx: prev.vx * 0.5,
            vy: prev.vy * 0.5,
            ..prev
        };
    }

    let inst_vx = (new_x - prev.x) / dt_secs;
    let inst_vy = (new_y - prev.y) / dt_secs;
    // Light exponential smoothing prevents micro-jitter spikes while preserving flicks.
    let alpha = 0.65;
    CursorState {
        x: new_x,
        y: new_y,
        vx: (prev.vx * (1.0 - alpha) + inst_vx * alpha).clamp(-15_000.0, 15_000.0),
        vy: (prev.vy * (1.0 - alpha) + inst_vy * alpha).clamp(-15_000.0, 15_000.0),
        ..prev
    }
}
