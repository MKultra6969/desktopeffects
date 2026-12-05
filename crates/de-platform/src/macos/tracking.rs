//! macOS window tracking (`CGWindowListCopyWindowInfo` + PID fallback), fullscreen/maximized
//! detection, and global cursor/input tracking.

use de_core::policy::is_own_overlay_class;
use de_core::types::WindowRect;

use crate::macos::monitors::MacMonitorMapping;

const MIN_TRACKED_WINDOW_EXTENT_PT: i64 = 32;
const FULLSCREEN_TOLERANCE_PT: i32 = 2;

/// Raw window metadata extracted from `CGWindowListCopyWindowInfo` together with optional
/// PID-resolved application name (used on macOS 15-27 when `kCGWindowOwnerName` is omitted
/// without Screen Recording permission).
#[derive(Debug, Clone, PartialEq)]
pub struct RawMacWindowInfo {
    pub window_id: u64,
    pub owner_pid: i32,
    pub owner_name: Option<String>,
    pub resolved_app_name: Option<String>,
    pub layer: i32,
    pub alpha: f64,
    /// Window bounds in Quartz logical coordinates `[left, top, right, bottom]`.
    pub bounds: [i32; 4],
    pub is_onscreen: bool,
}

/// Edge-triggered input transitions derived from global mouse/modifier states.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputTransitions {
    pub left_clicked: bool,
    pub pickup_snowball: bool,
    pub release_snowball: bool,
    pub left_down: bool,
}

/// Pure state machine converting raw pointer button and Shift states into edge-triggered
/// click and snowball scoop/release transitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputStateMachine {
    prev_left_down: bool,
    prev_scoop_down: bool,
}

impl InputStateMachine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances the state machine from the current button and Shift states.
    pub fn update(
        &mut self,
        left_down: bool,
        right_down: bool,
        shift_down: bool,
    ) -> InputTransitions {
        let left_clicked = left_down && !self.prev_left_down;
        let scoop_down = right_down || shift_down;
        let pickup_snowball = scoop_down && !self.prev_scoop_down;
        let release_snowball = !scoop_down && self.prev_scoop_down;

        self.prev_left_down = left_down;
        self.prev_scoop_down = scoop_down;

        InputTransitions {
            left_clicked,
            pickup_snowball,
            release_snowball,
            left_down,
        }
    }

    /// Resets held state (e.g. when Accessibility trust is unavailable or disabled),
    /// emitting `release_snowball` if a scoop was previously active.
    pub fn reset(&mut self) -> InputTransitions {
        self.update(false, false, false)
    }
}

/// Checks whether a macOS window owner name belongs to system shell chrome.
///
/// DesktopEffects' own overlay panels live in `current_pid` at `layer != 0` (`window_level = 23`),
/// while the separate-process Settings UI (`desktopeffects --settings`) is a normal `layer == 0`
/// window that SHOULD be tracked so desktop ice masks around it and clicks inside it are suppressed.
pub fn is_macos_shell_owner(owner: &str) -> bool {
    let lower = owner.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "window server"
            | "windowserver"
            | "dock"
            | "wallpaper"
            | "control center"
            | "controlcenter"
            | "systemuiserver"
            | "notification center"
            | "notificationcenter"
            | "spotlight"
            | "loginwindow"
            | "screensaverengine"
    )
}

fn is_desktopeffects_owner(owner: &str) -> bool {
    is_own_overlay_class(owner)
}

/// Resolves the canonical `app_class` for a macOS window with fallback priority:
/// non-empty `owner_name` -> non-empty `resolved_app_name` -> `"pid-<owner_pid>"`.
pub fn resolve_macos_app_class(
    owner_name: Option<&str>,
    resolved_app_name: Option<&str>,
    owner_pid: i32,
) -> String {
    if let Some(name) = owner_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    if let Some(name) = resolved_app_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    format!("pid-{owner_pid}")
}

/// Determines whether a raw macOS window should be tracked as a snow ledge / occluder.
///
/// Finder's desktop canvas lives at `kCGDesktopWindowLevel` (`layer != 0`), so requiring
/// `layer == 0` excludes it cleanly while still tracking normal and native fullscreen Finder windows.
pub fn should_track_macos_window(
    raw: &RawMacWindowInfo,
    current_pid: i32,
    monitors: &[MacMonitorMapping],
) -> bool {
    let _ = monitors;

    if raw.owner_pid == current_pid || raw.layer != 0 || !raw.is_onscreen {
        return false;
    }
    if !raw.alpha.is_finite() || raw.alpha <= 0.01 {
        return false;
    }

    let width = i64::from(raw.bounds[2]) - i64::from(raw.bounds[0]);
    let height = i64::from(raw.bounds[3]) - i64::from(raw.bounds[1]);
    if width < MIN_TRACKED_WINDOW_EXTENT_PT || height < MIN_TRACKED_WINDOW_EXTENT_PT {
        return false;
    }

    let app_class = resolve_macos_app_class(
        raw.owner_name.as_deref(),
        raw.resolved_app_name.as_deref(),
        raw.owner_pid,
    );
    if is_macos_shell_owner(&app_class) {
        return false;
    }
    if raw
        .resolved_app_name
        .as_deref()
        .is_some_and(is_macos_shell_owner)
    {
        return false;
    }

    true
}

fn covers_bounds_with_tolerance(win: [i32; 4], target: [i32; 4], tol: i32) -> bool {
    if target[2] <= target[0] || target[3] <= target[1] {
        return false;
    }
    if win[2] <= win[0] || win[3] <= win[1] {
        return false;
    }
    i64::from(win[0]) <= i64::from(target[0]) + i64::from(tol)
        && i64::from(win[1]) <= i64::from(target[1]) + i64::from(tol)
        && i64::from(win[2]) >= i64::from(target[2]) - i64::from(tol)
        && i64::from(win[3]) >= i64::from(target[3]) - i64::from(tol)
}

/// Returns whether a macOS window is truly fullscreen on its monitor (`mon_bounds`).
///
/// Matches two macOS fullscreen geometries within `<= 2` pt tolerance:
/// 1. Edge-to-edge coverage of `mon_bounds` (standard/external displays or apps spanning into the
///    camera housing), provided it is not identical to a strictly smaller `work_bounds`.
/// 2. Below-notch fullscreen on notched MacBooks, where macOS hides the Menu Bar inside the black
///    camera bezel (`win_bounds[1] <= work_bounds[1] + tol`) while the fullscreen window covers
///    the full width and bottom edge over any visible Dock (`mon_bounds[0..2]` & `mon_bounds[3]`),
///    or extends above `work_bounds[1]` when the Dock is auto-hidden.
pub fn is_macos_fullscreen(
    win_bounds: [i32; 4],
    mon_bounds: [i32; 4],
    work_bounds: [i32; 4],
) -> bool {
    if mon_bounds[2] <= mon_bounds[0] || mon_bounds[3] <= mon_bounds[1] {
        return false;
    }
    let work_reserves_space = work_bounds[0] > mon_bounds[0]
        || work_bounds[1] > mon_bounds[1]
        || work_bounds[2] < mon_bounds[2]
        || work_bounds[3] < mon_bounds[3];
    if work_reserves_space && win_bounds == work_bounds {
        return false;
    }
    if covers_bounds_with_tolerance(win_bounds, mon_bounds, FULLSCREEN_TOLERANCE_PT) {
        return true;
    }

    let work_reserves_top = work_bounds[1] > mon_bounds[1];
    let work_reserves_dock = work_bounds[0] > mon_bounds[0]
        || work_bounds[2] < mon_bounds[2]
        || work_bounds[3] < mon_bounds[3];
    if work_reserves_top && work_reserves_dock {
        let below_notch_bounds = [mon_bounds[0], work_bounds[1], mon_bounds[2], mon_bounds[3]];
        if covers_bounds_with_tolerance(win_bounds, below_notch_bounds, FULLSCREEN_TOLERANCE_PT) {
            return true;
        }
    }

    work_reserves_top
        && i64::from(win_bounds[1]) < i64::from(work_bounds[1]) - i64::from(FULLSCREEN_TOLERANCE_PT)
        && i64::from(win_bounds[0]) <= i64::from(mon_bounds[0]) + i64::from(FULLSCREEN_TOLERANCE_PT)
        && i64::from(win_bounds[2]) >= i64::from(mon_bounds[2]) - i64::from(FULLSCREEN_TOLERANCE_PT)
        && i64::from(win_bounds[3]) >= i64::from(mon_bounds[3]) - i64::from(FULLSCREEN_TOLERANCE_PT)
}

/// Returns whether a macOS window fills its monitor's usable work area (`work_bounds`)
/// within `<= 2` pt tolerance on every side.
pub fn is_macos_maximized(win_bounds: [i32; 4], work_bounds: [i32; 4]) -> bool {
    covers_bounds_with_tolerance(win_bounds, work_bounds, FULLSCREEN_TOLERANCE_PT)
}

fn intersection_area(a: [i32; 4], b: [i32; 4]) -> i64 {
    let left = i64::from(a[0].max(b[0]));
    let top = i64::from(a[1].max(b[1]));
    let right = i64::from(a[2].min(b[2]));
    let bottom = i64::from(a[3].min(b[3]));
    (right - left).max(0) * (bottom - top).max(0)
}

fn best_monitor_for_bounds(
    bounds: [i32; 4],
    monitors: &[MacMonitorMapping],
) -> Option<&MacMonitorMapping> {
    monitors
        .iter()
        .map(|m| (m, intersection_area(bounds, m.quartz_bounds)))
        .filter(|(_, area)| *area > 0)
        .max_by_key(|(_, area)| *area)
        .map(|(m, _)| m)
}

/// Filters top-to-bottom raw macOS window descriptors into `WindowRect`s with bottom-up
/// `z_order` (`0` = bottommost, `max` = topmost) and fullscreen/maximized classification.
pub fn build_window_rects(
    raw_top_to_bottom: &[RawMacWindowInfo],
    current_pid: i32,
    monitors: &[MacMonitorMapping],
) -> Vec<WindowRect> {
    let mut windows = Vec::new();

    for raw in raw_top_to_bottom {
        if !should_track_macos_window(raw, current_pid, monitors) {
            continue;
        }

        let width = (i64::from(raw.bounds[2]) - i64::from(raw.bounds[0])).max(0) as u32;
        let height = (i64::from(raw.bounds[3]) - i64::from(raw.bounds[1])).max(0) as u32;
        if width == 0 || height == 0 {
            continue;
        }

        let raw_app_class = resolve_macos_app_class(
            raw.owner_name.as_deref(),
            raw.resolved_app_name.as_deref(),
            raw.owner_pid,
        );
        // Separate-process `layer == 0` windows owned by DesktopEffects belong to the Settings UI.
        // Normalize `app_class` so `de_core::policy::is_own_overlay_class` does not treat it as a
        // transparent overlay (allowing desktop-ice masking & window-top ledges) while
        // `is_settings_window_at` still recognizes it to suppress click effects.
        let is_settings_window = is_desktopeffects_owner(&raw_app_class)
            || raw
                .resolved_app_name
                .as_deref()
                .is_some_and(is_desktopeffects_owner);
        let app_class = if is_settings_window {
            "desktopeffects-settings".to_string()
        } else {
            raw_app_class
        };

        let (is_fullscreen, is_maximized) =
            if let Some(mon) = best_monitor_for_bounds(raw.bounds, monitors) {
                let fs = is_macos_fullscreen(raw.bounds, mon.quartz_bounds, mon.quartz_work_bounds);
                let max = !fs && is_macos_maximized(raw.bounds, mon.quartz_work_bounds);
                (fs, max)
            } else {
                (false, false)
            };

        windows.push(WindowRect {
            id: raw.window_id,
            x: raw.bounds[0],
            y: raw.bounds[1],
            width,
            height,
            z_order: 0,
            is_minimized: false,
            is_fullscreen,
            is_desktop_or_panel: false,
            is_maximized,
            is_on_other_desktop: false,
            app_class,
        });
    }

    let len = windows.len();
    for (idx, win) in windows.iter_mut().enumerate() {
        win.z_order = (len - 1 - idx) as u32;
    }

    windows
}

/// Checks whether the topmost visible window at logical Quartz coordinates `(x, y)` belongs
/// to the DesktopEffects settings window (matched by `settings_pid` or `app_class`).
pub fn is_settings_window_at(
    x: f32,
    y: f32,
    windows: &[WindowRect],
    settings_pid: Option<i32>,
) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    let Some(top) = windows
        .iter()
        .filter(|w| !w.is_minimized && !w.is_on_other_desktop && w.width > 0 && w.height > 0)
        .filter(|w| {
            let left = w.x as f32;
            let top = w.y as f32;
            let right = left + w.width as f32;
            let bottom = top + w.height as f32;
            x >= left && y >= top && x < right && y < bottom
        })
        .max_by_key(|w| w.z_order)
    else {
        return false;
    };

    if let Some(pid) = settings_pid
        && top.app_class == format!("pid-{pid}")
    {
        return true;
    }

    let lower = top.app_class.trim().to_ascii_lowercase();
    is_own_overlay_class(&lower)
        || lower == "desktopeffects-settings"
        || lower.starts_with("desktopeffects")
}

/// Returns `true` if any visible normal-layer window owned by `pid` covers `(x, y)`.
pub fn is_point_in_any_window_with_pid(
    x: f32,
    y: f32,
    raw_windows: &[RawMacWindowInfo],
    pid: i32,
) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    raw_windows.iter().any(|w| {
        w.owner_pid == pid
            && w.layer == 0
            && w.is_onscreen
            && w.alpha.is_finite()
            && w.alpha > 0.01
            && x >= w.bounds[0] as f32
            && y >= w.bounds[1] as f32
            && x < w.bounds[2] as f32
            && y < w.bounds[3] as f32
    })
}

#[cfg(target_os = "macos")]
mod macos_ffi {
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    use de_core::policy::update_cursor_velocity;
    use de_core::types::{CursorState, WindowRect};
    use objc2_app_kit::{NSEvent, NSRunningApplication};
    use objc2_core_foundation::{
        CFBoolean, CFDictionary, CFNumber, CGRect, CFString, CFType,
    };
    use objc2_core_graphics::{
        CGEventFlags, CGEventSource, CGEventSourceStateID, CGMouseButton,
        CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
        kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowIsOnscreen, kCGWindowLayer,
        kCGWindowNumber, kCGWindowOwnerName, kCGWindowOwnerPID,
    };

    use super::{InputStateMachine, InputTransitions, RawMacWindowInfo, build_window_rects};
    use crate::macos::monitors::{MacMonitorMapping, cocoa_point_to_quartz};
    use crate::macos::permissions::check_permissions;

    fn cf_dict_get<'a>(dict: &'a CFDictionary, key: &CFString) -> Option<&'a CFType> {
        let key_ptr: *const c_void = (key as *const CFString).cast();
        // SAFETY: `dict` is a CoreFoundation dictionary whose keys are `CFString` instances.
        let val_ptr = unsafe { dict.value(key_ptr) };
        if val_ptr.is_null() {
            None
        } else {
            // SAFETY: Non-null values in `CGWindowListCopyWindowInfo` dictionaries are valid
            // CoreFoundation objects borrowed for the lifetime of `dict`.
            Some(unsafe { &*val_ptr.cast::<CFType>() })
        }
    }

    fn trim_non_empty(raw: String) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else if trimmed.len() == raw.len() {
            Some(raw)
        } else {
            Some(trimmed.to_string())
        }
    }

    fn lookup_running_app_name(pid: i32) -> Option<String> {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        app.localizedName()
            .and_then(|s| trim_non_empty(s.to_string()))
            .or_else(|| {
                app.bundleIdentifier()
                    .and_then(|s| trim_non_empty(s.to_string()))
            })
    }

    fn cached_running_app_name(
        pid: i32,
        cache: &mut HashMap<i32, Option<String>>,
    ) -> Option<String> {
        cache
            .entry(pid)
            .or_insert_with(|| lookup_running_app_name(pid))
            .clone()
    }

    /// Enumerates on-screen macOS windows via `CGWindowListCopyWindowInfo` in top-to-bottom order,
    /// resolving missing `kCGWindowOwnerName` entries through a bounded `NSRunningApplication` PID cache.
    pub fn enumerate_raw_windows(
        pid_cache: &mut HashMap<i32, Option<String>>,
    ) -> Vec<RawMacWindowInfo> {
        let options =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let Some(array) = CGWindowListCopyWindowInfo(options, kCGNullWindowID) else {
            pid_cache.clear();
            return Vec::new();
        };

        let count = array.count().max(0);
        let mut raw_windows = Vec::with_capacity(count as usize);
        let mut seen_pids = HashSet::new();

        for idx in 0..count {
            // SAFETY: `idx` is strictly within `0..array.count()`.
            let elem_ptr = unsafe { array.value_at_index(idx) };
            if elem_ptr.is_null() {
                continue;
            }
            // SAFETY: Elements of `CGWindowListCopyWindowInfo` are CoreFoundation objects
            // (`CFDictionaryRef`) valid while `array` is alive.
            let cf_elem = unsafe { &*elem_ptr.cast::<CFType>() };
            let Some(dict) = cf_elem.downcast_ref::<CFDictionary>() else {
                continue;
            };

            let Some(window_id) = cf_dict_get(dict, unsafe { kCGWindowNumber })
                .and_then(|v| v.downcast_ref::<CFNumber>())
                .and_then(CFNumber::as_i64)
                .and_then(|n| u64::try_from(n).ok())
                .filter(|&id| id != 0)
            else {
                continue;
            };

            let owner_pid = cf_dict_get(dict, unsafe { kCGWindowOwnerPID })
                .and_then(|v| v.downcast_ref::<CFNumber>())
                .and_then(CFNumber::as_i32)
                .unwrap_or(0);

            let layer = cf_dict_get(dict, unsafe { kCGWindowLayer })
                .and_then(|v| v.downcast_ref::<CFNumber>())
                .and_then(CFNumber::as_i32)
                .unwrap_or(-1);

            let alpha = cf_dict_get(dict, unsafe { kCGWindowAlpha })
                .and_then(|v| v.downcast_ref::<CFNumber>())
                .and_then(CFNumber::as_f64)
                .unwrap_or(1.0);

            let is_onscreen = match cf_dict_get(dict, unsafe { kCGWindowIsOnscreen }) {
                Some(v) => {
                    if let Some(flag) = v.downcast_ref::<CFBoolean>() {
                        flag.as_bool()
                    } else if let Some(num) = v.downcast_ref::<CFNumber>() {
                        num.as_i32().is_some_and(|x| x != 0)
                    } else {
                        true
                    }
                }
                None => true,
            };

            let Some(bounds_dict) = cf_dict_get(dict, unsafe { kCGWindowBounds })
                .and_then(|v| v.downcast_ref::<CFDictionary>())
            else {
                continue;
            };

            let mut cg_rect = CGRect::ZERO;
            // SAFETY: `bounds_dict` is a valid `CFDictionary` and `&mut cg_rect` is a valid
            // writable pointer.
            if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds_dict), &mut cg_rect) } {
                continue;
            }
            if !cg_rect.origin.x.is_finite()
                || !cg_rect.origin.y.is_finite()
                || !cg_rect.size.width.is_finite()
                || !cg_rect.size.height.is_finite()
            {
                continue;
            }

            let left = cg_rect.origin.x.round() as i32;
            let top = cg_rect.origin.y.round() as i32;
            let right = (cg_rect.origin.x + cg_rect.size.width).round() as i32;
            let bottom = (cg_rect.origin.y + cg_rect.size.height).round() as i32;

            let owner_name = cf_dict_get(dict, unsafe { kCGWindowOwnerName })
                .and_then(|v| v.downcast_ref::<CFString>())
                .and_then(|s| trim_non_empty(s.to_string()));

            let resolved_app_name = if owner_name.is_none() && owner_pid > 0 {
                seen_pids.insert(owner_pid);
                cached_running_app_name(owner_pid, pid_cache)
            } else {
                if owner_pid > 0 && pid_cache.contains_key(&owner_pid) {
                    seen_pids.insert(owner_pid);
                }
                None
            };

            raw_windows.push(RawMacWindowInfo {
                window_id,
                owner_pid,
                owner_name,
                resolved_app_name,
                layer,
                alpha,
                bounds: [left, top, right, bottom],
                is_onscreen,
            });
        }

        pid_cache.retain(|pid, _| seen_pids.contains(pid));
        raw_windows
    }

    /// Enumerates tracked desktop windows in bottom-up `z_order` with fullscreen/maximized flags.
    pub fn enumerate_windows(
        monitors: &[MacMonitorMapping],
        current_pid: i32,
        pid_cache: &mut HashMap<i32, Option<String>>,
    ) -> Vec<WindowRect> {
        let raw_windows = enumerate_raw_windows(pid_cache);
        build_window_rects(&raw_windows, current_pid, monitors)
    }

    /// Tracks global cursor position (zero permissions required) and optional global button/Shift
    /// transitions (only when Accessibility is trusted and `DE_MACOS_NO_CLICK_MONITOR != "1"`).
    pub struct MacInputTracker {
        cursor: CursorState,
        initialized: bool,
        state_machine: InputStateMachine,
        click_monitor_disabled: bool,
        accessibility_trusted: bool,
        last_trust_check: Instant,
    }

    impl MacInputTracker {
        const TRUST_RECHECK_INTERVAL: Duration = Duration::from_secs(2);

        pub fn new() -> Self {
            let click_monitor_disabled =
                std::env::var("DE_MACOS_NO_CLICK_MONITOR").as_deref() == Ok("1");
            let accessibility_trusted = if click_monitor_disabled {
                false
            } else {
                check_permissions().accessibility_trusted
            };

            Self {
                cursor: CursorState::default(),
                initialized: false,
                state_machine: InputStateMachine::new(),
                click_monitor_disabled,
                accessibility_trusted,
                last_trust_check: Instant::now(),
            }
        }

        /// Polls global cursor coordinates and (if trusted) mouse buttons & Shift modifier.
        pub fn poll(
            &mut self,
            primary_height: f64,
            dt_secs: f32,
        ) -> (CursorState, InputTransitions) {
            let pt = NSEvent::mouseLocation();
            let (qx, qy) = cocoa_point_to_quartz(pt.x, pt.y, primary_height);

            if !self.click_monitor_disabled
                && self.last_trust_check.elapsed() >= Self::TRUST_RECHECK_INTERVAL
            {
                self.accessibility_trusted = check_permissions().accessibility_trusted;
                self.last_trust_check = Instant::now();
            }

            let transitions = if !self.click_monitor_disabled && self.accessibility_trusted {
                let left_down = CGEventSource::button_state(
                    CGEventSourceStateID::HIDSystemState,
                    CGMouseButton::Left,
                );
                let right_down = CGEventSource::button_state(
                    CGEventSourceStateID::HIDSystemState,
                    CGMouseButton::Right,
                );
                let flags = CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState);
                let shift_down = flags.contains(CGEventFlags::MaskShift);
                self.state_machine.update(left_down, right_down, shift_down)
            } else {
                self.state_machine.reset()
            };

            let mut next_cursor = if self.initialized {
                update_cursor_velocity(self.cursor, qx, qy, dt_secs)
            } else {
                self.initialized = true;
                CursorState {
                    x: qx,
                    y: qy,
                    vx: 0.0,
                    vy: 0.0,
                    left_down: false,
                }
            };
            next_cursor.left_down = transitions.left_down;
            self.cursor = next_cursor;

            (self.cursor, transitions)
        }

        /// Returns the last polled cursor state.
        pub fn cursor_state(&self) -> CursorState {
            self.cursor
        }
    }

    impl Default for MacInputTracker {
        fn default() -> Self {
            Self::new()
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos_ffi::{MacInputTracker, enumerate_raw_windows, enumerate_windows};

#[cfg(test)]
mod tests {
    use de_core::types::MonitorInfo;

    use super::*;

    fn sample_macbook_monitor() -> MacMonitorMapping {
        MacMonitorMapping {
            cocoa_frame: [0.0, 0.0, 1512.0, 982.0],
            quartz_bounds: [0, 0, 1512, 982],
            quartz_work_bounds: [0, 38, 1512, 912],
            monitor: MonitorInfo {
                id: 1,
                name: "Built-in Retina Display".to_string(),
                x: 0,
                y: 0,
                width: 3024,
                height: 1964,
                scale_factor: 2.0,
                refresh_hz: 120.0,
            },
        }
    }

    fn raw_window(id: u64, pid: i32, owner: Option<&str>, bounds: [i32; 4]) -> RawMacWindowInfo {
        RawMacWindowInfo {
            window_id: id,
            owner_pid: pid,
            owner_name: owner.map(ToString::to_string),
            resolved_app_name: None,
            layer: 0,
            alpha: 1.0,
            bounds,
            is_onscreen: true,
        }
    }

    #[test]
    fn shell_owners_are_detected_case_insensitively() {
        for owner in [
            "Window Server",
            "windowserver",
            "Dock",
            "Wallpaper",
            "Control Center",
            "ControlCenter",
            "SystemUIServer",
            "Notification Center",
            "NotificationCenter",
            "Spotlight",
            "loginwindow",
            "ScreenSaverEngine",
        ] {
            assert!(is_macos_shell_owner(owner), "expected shell owner: {owner}");
        }
        assert!(!is_macos_shell_owner("Safari"));
        assert!(!is_macos_shell_owner("Finder"));
        assert!(!is_macos_shell_owner("DesktopEffects"));
    }

    #[test]
    fn filters_layer_pid_alpha_tiny_offscreen_and_shell_windows() {
        let monitors = vec![sample_macbook_monitor()];
        let current_pid = 9999;

        let valid = raw_window(1, 100, Some("Safari"), [100, 100, 900, 700]);
        assert!(should_track_macos_window(&valid, current_pid, &monitors));

        // Own daemon PID
        let own_pid = raw_window(2, current_pid, Some("Safari"), [100, 100, 900, 700]);
        assert!(!should_track_macos_window(&own_pid, current_pid, &monitors));

        // Non-zero layer (e.g. Finder desktop canvas at kCGDesktopWindowLevel or Menu Bar)
        let mut desktop_canvas = raw_window(3, 200, Some("Finder"), [0, 0, 1512, 982]);
        desktop_canvas.layer = -2_147_483_623;
        assert!(!should_track_macos_window(
            &desktop_canvas,
            current_pid,
            &monitors
        ));

        let mut floating_hud = raw_window(4, 201, Some("Safari"), [100, 100, 500, 400]);
        floating_hud.layer = 3;
        assert!(!should_track_macos_window(
            &floating_hud,
            current_pid,
            &monitors
        ));

        // Native fullscreen Finder window at layer 0 MUST still be tracked
        let finder_fullscreen = raw_window(5, 200, Some("Finder"), [0, 0, 1512, 982]);
        assert!(should_track_macos_window(
            &finder_fullscreen,
            current_pid,
            &monitors
        ));

        // Low alpha / invisible
        let mut faint = raw_window(6, 100, Some("Safari"), [100, 100, 500, 400]);
        faint.alpha = 0.01;
        assert!(!should_track_macos_window(&faint, current_pid, &monitors));

        // Offscreen
        let mut offscreen = raw_window(7, 100, Some("Safari"), [100, 100, 500, 400]);
        offscreen.is_onscreen = false;
        assert!(!should_track_macos_window(
            &offscreen,
            current_pid,
            &monitors
        ));

        // Tiny window (< 32pt in either dimension)
        let tiny_w = raw_window(8, 100, Some("Safari"), [100, 100, 131, 300]);
        assert!(!should_track_macos_window(&tiny_w, current_pid, &monitors));
        let tiny_h = raw_window(9, 100, Some("Safari"), [100, 100, 400, 131]);
        assert!(!should_track_macos_window(&tiny_h, current_pid, &monitors));

        // Shell owner
        let dock = raw_window(10, 50, Some("Dock"), [0, 912, 1512, 982]);
        assert!(!should_track_macos_window(&dock, current_pid, &monitors));

        // Separate-PID layer-0 DesktopEffects window (Settings UI) IS tracked so desktop ice
        // masks around it and clicks inside it suppress click effects, whereas layer != 0 overlay
        // panels (even from another PID) are excluded.
        let mut settings_win = raw_window(11, 8888, None, [200, 200, 800, 600]);
        settings_win.resolved_app_name = Some("org.desktopeffects.desktopeffects".to_string());
        assert!(should_track_macos_window(
            &settings_win,
            current_pid,
            &monitors
        ));

        let mut other_overlay = raw_window(12, 8888, Some("DesktopEffects"), [0, 0, 1512, 982]);
        other_overlay.layer = 23;
        assert!(!should_track_macos_window(
            &other_overlay,
            current_pid,
            &monitors
        ));
    }

    #[test]
    fn sequoia_owner_name_fallback_uses_resolved_app_name_then_pid() {
        assert_eq!(
            resolve_macos_app_class(Some("Safari"), Some("com.apple.Safari"), 42),
            "Safari"
        );
        assert_eq!(
            resolve_macos_app_class(Some("   "), Some("Telegram"), 42),
            "Telegram"
        );
        assert_eq!(
            resolve_macos_app_class(None, Some("Visual Studio Code"), 42),
            "Visual Studio Code"
        );
        assert_eq!(resolve_macos_app_class(None, Some(""), 42), "pid-42");
        assert_eq!(resolve_macos_app_class(None, None, 1337), "pid-1337");
    }

    #[test]
    fn build_window_rects_assigns_bottom_up_z_order_and_classifies_windows() {
        let monitors = vec![sample_macbook_monitor()];
        let current_pid = 9999;

        let mut sequoia_win = raw_window(101, 301, None, [200, 120, 1000, 720]);
        sequoia_win.resolved_app_name = Some("Safari".to_string());

        let zoomed_win = raw_window(102, 302, Some("Code"), [0, 38, 1512, 912]);
        let pid_only_win = raw_window(103, 303, None, [50, 80, 650, 500]);
        let ignored_dock = raw_window(104, 10, Some("Dock"), [0, 912, 1512, 982]);
        let fullscreen_win = raw_window(105, 304, Some("VLC"), [0, 0, 1512, 982]);

        let rects = build_window_rects(
            &[
                sequoia_win,
                ignored_dock,
                zoomed_win,
                pid_only_win,
                fullscreen_win,
            ],
            current_pid,
            &monitors,
        );

        assert_eq!(rects.len(), 4);

        // Topmost in CGWindowList gets highest z_order (3), bottommost gets 0.
        assert_eq!(rects[0].id, 101);
        assert_eq!(rects[0].z_order, 3);
        assert_eq!(rects[0].app_class, "Safari");
        assert!(!rects[0].is_fullscreen);
        assert!(!rects[0].is_maximized);

        assert_eq!(rects[1].id, 102);
        assert_eq!(rects[1].z_order, 2);
        assert_eq!(rects[1].app_class, "Code");
        assert!(!rects[1].is_fullscreen);
        assert!(rects[1].is_maximized);

        assert_eq!(rects[2].id, 103);
        assert_eq!(rects[2].z_order, 1);
        assert_eq!(rects[2].app_class, "pid-303");

        assert_eq!(rects[3].id, 105);
        assert_eq!(rects[3].z_order, 0);
        assert_eq!(rects[3].app_class, "VLC");
        assert!(rects[3].is_fullscreen);
        assert!(!rects[3].is_maximized);
    }

    #[test]
    fn fullscreen_vs_maximized_handles_visible_chrome_and_autohide() {
        let mon = [0, 0, 1512, 982];
        let work_visible_chrome = [0, 38, 1512, 912];
        let work_autohide_dock = [0, 38, 1512, 982];
        let work_autohide_all = [0, 0, 1512, 982];

        // Normal window covering only work area -> maximized, NOT fullscreen
        assert!(!is_macos_fullscreen(
            work_visible_chrome,
            mon,
            work_visible_chrome
        ));
        assert!(is_macos_maximized(work_visible_chrome, work_visible_chrome));

        // Fullscreen window covering full monitor (exact and within 2pt tolerance)
        assert!(is_macos_fullscreen(mon, mon, work_visible_chrome));
        assert!(is_macos_fullscreen([1, 2, 1510, 980], mon, work_visible_chrome));
        assert!(!is_macos_fullscreen(
            [3, 0, 1512, 982],
            mon,
            work_visible_chrome
        ));

        // Auto-hide Dock only (Menu Bar still visible at top 38pt)
        assert!(!is_macos_fullscreen(
            work_autohide_dock,
            mon,
            work_autohide_dock
        ));
        assert!(is_macos_maximized(work_autohide_dock, work_autohide_dock));
        assert!(is_macos_fullscreen(mon, mon, work_autohide_dock));

        // Auto-hide both Menu Bar and Dock -> full monitor coverage counts as fullscreen
        assert!(is_macos_fullscreen(mon, mon, work_autohide_all));
        assert!(is_macos_maximized(mon, work_autohide_all));

        // Notched MacBook native/HTML5 fullscreen below the top bezel (`[0, 38..40, W, H]`):
        // covers the full width and bottom edge over the visible Dock -> MUST count as fullscreen.
        let notch_mon = [0, 0, 1800, 1169];
        let notch_work = [0, 40, 1800, 1104];
        assert!(!is_macos_fullscreen([0, 40, 1800, 1104], notch_mon, notch_work));
        assert!(is_macos_fullscreen([0, 40, 1800, 1169], notch_mon, notch_work));
        assert!(is_macos_fullscreen([0, 38, 1800, 1169], notch_mon, notch_work));
        assert!(is_macos_fullscreen([0, 37, 1800, 1169], notch_mon, notch_work));
        // Side Dock + notched fullscreen below top bezel
        let left_dock_work = [70, 40, 1800, 1169];
        assert!(!is_macos_fullscreen([70, 40, 1800, 1169], notch_mon, left_dock_work));
        assert!(is_macos_fullscreen([0, 40, 1800, 1169], notch_mon, left_dock_work));
        // Auto-hidden Dock + fullscreen extending above menu-bar work top (`32 < 38 - 2`)
        assert!(is_macos_fullscreen([0, 32, 1512, 982], mon, work_autohide_dock));
    }

    #[test]
    fn settings_window_is_tracked_with_normalized_class_for_masking_and_click_suppression() {
        let monitors = vec![sample_macbook_monitor()];
        let current_pid = 9999;
        let settings_raw = raw_window(200, 8888, Some("DesktopEffects"), [240, 120, 1200, 800]);
        let rects = build_window_rects(&[settings_raw], current_pid, &monitors);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].app_class, "desktopeffects-settings");
        assert!(!is_own_overlay_class(&rects[0].app_class));
        assert!(is_settings_window_at(500.0, 400.0, &rects, None));
        assert!(!is_settings_window_at(50.0, 50.0, &rects, None));
    }

    #[test]
    fn input_state_machine_emits_click_and_snowball_edges() {
        let mut sm = InputStateMachine::new();

        // Idle
        assert_eq!(
            sm.update(false, false, false),
            InputTransitions {
                left_clicked: false,
                pickup_snowball: false,
                release_snowball: false,
                left_down: false,
            }
        );

        // Left button press -> rising edge click
        assert_eq!(
            sm.update(true, false, false),
            InputTransitions {
                left_clicked: true,
                pickup_snowball: false,
                release_snowball: false,
                left_down: true,
            }
        );

        // Held left button -> no duplicate click
        assert_eq!(
            sm.update(true, false, false),
            InputTransitions {
                left_clicked: false,
                pickup_snowball: false,
                release_snowball: false,
                left_down: true,
            }
        );

        // Release left, press right -> snowball pickup
        assert_eq!(
            sm.update(false, true, false),
            InputTransitions {
                left_clicked: false,
                pickup_snowball: true,
                release_snowball: false,
                left_down: false,
            }
        );

        // Press Shift while right still held -> stays scooped, no duplicate pickup
        assert_eq!(
            sm.update(false, true, true),
            InputTransitions {
                left_clicked: false,
                pickup_snowball: false,
                release_snowball: false,
                left_down: false,
            }
        );

        // Release right while Shift still held -> still scooped
        assert_eq!(
            sm.update(false, false, true),
            InputTransitions {
                left_clicked: false,
                pickup_snowball: false,
                release_snowball: false,
                left_down: false,
            }
        );

        // Release Shift -> snowball release
        assert_eq!(
            sm.update(false, false, false),
            InputTransitions {
                left_clicked: false,
                pickup_snowball: false,
                release_snowball: true,
                left_down: false,
            }
        );

        // Shift alone also scoops, and reset releases it cleanly
        assert!(sm.update(false, false, true).pickup_snowball);
        assert!(sm.reset().release_snowball);
    }

    #[test]
    fn settings_window_hit_testing_respects_z_order_and_pid() {
        let windows = vec![
            WindowRect {
                id: 1,
                x: 100,
                y: 100,
                width: 600,
                height: 500,
                z_order: 1,
                app_class: "DesktopEffects".to_string(),
                ..Default::default()
            },
            WindowRect {
                id: 2,
                x: 300,
                y: 200,
                width: 400,
                height: 400,
                z_order: 2,
                app_class: "Safari".to_string(),
                ..Default::default()
            },
            WindowRect {
                id: 3,
                x: 800,
                y: 100,
                width: 300,
                height: 300,
                z_order: 3,
                app_class: "pid-5555".to_string(),
                ..Default::default()
            },
        ];

        assert!(is_settings_window_at(150.0, 150.0, &windows, None));
        // Occluded by higher-z Safari window
        assert!(!is_settings_window_at(350.0, 250.0, &windows, None));
        // Matched via settings_pid fallback
        assert!(is_settings_window_at(850.0, 150.0, &windows, Some(5555)));
        assert!(!is_settings_window_at(850.0, 150.0, &windows, Some(4444)));
        assert!(!is_settings_window_at(10.0, 10.0, &windows, Some(5555)));

        let raw = vec![raw_window(10, 5555, None, [800, 100, 1100, 400])];
        assert!(is_point_in_any_window_with_pid(850.0, 150.0, &raw, 5555));
        assert!(!is_point_in_any_window_with_pid(850.0, 150.0, &raw, 1234));
    }
}
