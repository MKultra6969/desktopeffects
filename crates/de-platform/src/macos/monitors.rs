//! macOS monitor enumeration, Cocoa <-> Quartz coordinate conversion, Retina/ProMotion helpers,
//! and display topology diffing.

use std::collections::HashMap;

use de_core::types::MonitorInfo;

/// Raw macOS monitor specification (pure Rust representation for deterministic cross-OS tests).
#[derive(Debug, Clone, PartialEq)]
pub struct MacMonitorSpec {
    pub id: u64,
    pub name: String,
    /// Cocoa `NSScreen.frame` as `[x, y, width, height]` in logical points (bottom-left origin, Y up).
    pub cocoa_frame: [f64; 4],
    /// Cocoa `NSScreen.visibleFrame` as `[x, y, width, height]` in logical points.
    pub cocoa_visible_frame: [f64; 4],
    /// Backing scale factor (e.g. `2.0` on Retina, `1.0` on standard displays).
    pub scale_factor: f32,
    /// Effective refresh rate in Hz (e.g. `120.0` on ProMotion, `60.0` fallback).
    pub refresh_hz: f32,
}

/// Normalized macOS monitor mapping bridging Cocoa `NSWindow` frames and Quartz/`de-core` coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct MacMonitorMapping {
    /// Original Cocoa frame `[x, y, width, height]` in logical points.
    pub cocoa_frame: [f64; 4],
    /// Full display bounds in Quartz coordinates `[left, top, right, bottom]` (top-left origin, Y down).
    pub quartz_bounds: [i32; 4],
    /// Usable work-area bounds (excluding menu bar & Dock) in Quartz `[left, top, right, bottom]`.
    pub quartz_work_bounds: [i32; 4],
    /// Platform-agnostic `MonitorInfo` (`x, y` logical Quartz, `width, height` physical pixels).
    pub monitor: MonitorInfo,
}

/// Diff between old and new macOS monitor topologies for hotplug / DPI reconciliation.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MacMonitorLayoutDiff {
    /// Monitor IDs removed from the active display topology.
    pub removed: Vec<u64>,
    /// Monitors whose Cocoa/Quartz origin, scale factor, refresh rate, and name stayed the same
    /// and only physical dimensions changed (can be resized in place).
    pub resized: Vec<MacMonitorMapping>,
    /// Monitors whose ID persisted, but origin, scale factor, refresh rate, or name changed
    /// (require recreating the overlay panel and render worker so `MonitorInfo` updates cleanly).
    pub recreated: Vec<MacMonitorMapping>,
    /// Newly connected monitors.
    pub added: Vec<MacMonitorMapping>,
}

impl MacMonitorLayoutDiff {
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty()
            && self.resized.is_empty()
            && self.recreated.is_empty()
            && self.added.is_empty()
    }
}

/// Converts a Cocoa point `(x, y)` (bottom-left primary origin, Y up) into Quartz/`de-core`
/// logical coordinates (top-left primary origin, Y down).
pub fn cocoa_point_to_quartz(x: f64, y: f64, primary_height: f64) -> (f32, f32) {
    (x as f32, (primary_height - y) as f32)
}

/// Converts a Cocoa rectangle `[x, y, width, height]` into Quartz `[left, top, right, bottom]`.
pub fn cocoa_rect_to_quartz(rect: [f64; 4], primary_height: f64) -> [i32; 4] {
    let left = rect[0].round() as i32;
    let top = (primary_height - (rect[1] + rect[3])).round() as i32;
    let right = (rect[0] + rect[2]).round() as i32;
    let bottom = (primary_height - rect[1]).round() as i32;
    [left, top, right, bottom]
}

/// Converts a Quartz rectangle `[left, top, right, bottom]` into Cocoa `[x, y, width, height]`.
pub fn quartz_rect_to_cocoa(rect: [i32; 4], primary_height: f64) -> [f64; 4] {
    let x = f64::from(rect[0]);
    let w = f64::from(rect[2] - rect[0]).max(0.0);
    let h = f64::from(rect[3] - rect[1]).max(0.0);
    let y = primary_height - (f64::from(rect[1]) + h);
    [x, y, w, h]
}

/// Resolves the effective overlay render scale on macOS.
///
/// On Retina displays (`backing_scale >= 1.5`), rendering a full-screen transparent overlay at
/// native `2.0x` (e.g. `3024x1964` = ~6M pixels) multiplies fragment shader and WindowServer
/// compositing bandwidth by 4x and can cause system-wide stutter on battery. Defaults to `1.0`
/// logical resolution on Retina (hardware-scaled by Apple's display engine while keeping all
/// logical window/cursor coordinates exact), overridable via `DE_MACOS_RENDER_SCALE`
/// (`"native"` / `"retina"` or a float in `0.5..=backing_scale`).
pub fn resolve_macos_render_scale(backing_scale: f32, env_override: Option<&str>) -> f32 {
    let native = sanitize_scale_factor(backing_scale);
    if let Some(raw) = env_override {
        let trimmed = raw.trim().to_ascii_lowercase();
        if matches!(trimmed.as_str(), "native" | "retina" | "full") {
            return native;
        }
        if let Ok(parsed) = trimmed.parse::<f32>()
            && parsed.is_finite()
            && parsed > 0.0
        {
            return parsed.clamp(0.5, native.max(1.0));
        }
    }
    if native >= 1.5 { 1.0 } else { native }
}

/// Resolves display refresh rate prioritizing `NSScreen.maximumFramesPerSecond` over
/// `CGDisplayModeGetRefreshRate` (which returns `0.0` on Apple Silicon ProMotion panels).
pub fn resolve_refresh_hz(max_fps: isize, mode_hz: f64) -> f32 {
    if max_fps >= 1 {
        max_fps as f32
    } else if mode_hz.is_finite() && mode_hz >= 1.0 {
        mode_hz as f32
    } else {
        60.0
    }
}

fn normalized_base_name(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "Display"
    } else {
        trimmed
    }
}

fn sanitize_scale_factor(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor.max(0.25)
    } else {
        1.0
    }
}

fn sanitize_refresh_hz(refresh_hz: f32) -> f32 {
    if refresh_hz.is_finite() && refresh_hz >= 1.0 {
        refresh_hz
    } else {
        60.0
    }
}

/// Builds `MacMonitorMapping`s from raw `MacMonitorSpec`s, converting Cocoa frames into
/// Quartz/`de-core` coordinates, computing physical pixel sizes, and deduplicating identical names.
pub fn layout_macos_monitors(
    specs: &[MacMonitorSpec],
    primary_height: f64,
) -> Vec<MacMonitorMapping> {
    if specs.is_empty() {
        return Vec::new();
    }

    let mut name_counts: HashMap<&str, usize> = HashMap::with_capacity(specs.len());
    for spec in specs {
        *name_counts
            .entry(normalized_base_name(&spec.name))
            .or_insert(0) += 1;
    }

    specs
        .iter()
        .map(|spec| {
            let base_name = normalized_base_name(&spec.name);
            let name = if name_counts.get(base_name).copied().unwrap_or(0) > 1 {
                format!("{base_name} #{}", spec.id)
            } else {
                base_name.to_string()
            };

            let quartz_bounds = cocoa_rect_to_quartz(spec.cocoa_frame, primary_height);
            let quartz_work_bounds = cocoa_rect_to_quartz(spec.cocoa_visible_frame, primary_height);

            let scale_factor = sanitize_scale_factor(spec.scale_factor);
            let logical_w = if spec.cocoa_frame[2].is_finite() {
                spec.cocoa_frame[2].max(0.0)
            } else {
                0.0
            };
            let logical_h = if spec.cocoa_frame[3].is_finite() {
                spec.cocoa_frame[3].max(0.0)
            } else {
                0.0
            };
            let phys_w = (logical_w * f64::from(scale_factor)).round().max(1.0) as u32;
            let phys_h = (logical_h * f64::from(scale_factor)).round().max(1.0) as u32;
            let refresh_hz = sanitize_refresh_hz(spec.refresh_hz);

            MacMonitorMapping {
                cocoa_frame: spec.cocoa_frame,
                quartz_bounds,
                quartz_work_bounds,
                monitor: MonitorInfo {
                    id: spec.id,
                    name,
                    x: quartz_bounds[0],
                    y: quartz_bounds[1],
                    width: phys_w,
                    height: phys_h,
                    scale_factor,
                    refresh_hz,
                },
            }
        })
        .collect()
}

/// Computes the surface lifecycle operations needed to transition from `old` to `new` monitors.
pub fn diff_macos_monitors(
    old: &[MacMonitorMapping],
    new: &[MacMonitorMapping],
) -> MacMonitorLayoutDiff {
    let mut diff = MacMonitorLayoutDiff::default();

    for old_m in old {
        if !new.iter().any(|n| n.monitor.id == old_m.monitor.id) {
            diff.removed.push(old_m.monitor.id);
        }
    }

    for new_m in new {
        match old.iter().find(|o| o.monitor.id == new_m.monitor.id) {
            None => diff.added.push(new_m.clone()),
            Some(old_m) => {
                let same_cocoa_origin = (old_m.cocoa_frame[0] - new_m.cocoa_frame[0]).abs() < 0.5
                    && (old_m.cocoa_frame[1] - new_m.cocoa_frame[1]).abs() < 0.5;
                let same_logical_origin =
                    old_m.monitor.x == new_m.monitor.x && old_m.monitor.y == new_m.monitor.y;
                let same_size = old_m.monitor.width == new_m.monitor.width
                    && old_m.monitor.height == new_m.monitor.height;
                let same_scale =
                    (old_m.monitor.scale_factor - new_m.monitor.scale_factor).abs() <= 0.01;
                let same_refresh =
                    (old_m.monitor.refresh_hz - new_m.monitor.refresh_hz).abs() <= 0.5;
                let same_name = old_m.monitor.name == new_m.monitor.name;

                if same_cocoa_origin
                    && same_logical_origin
                    && same_size
                    && same_scale
                    && same_refresh
                    && same_name
                {
                    continue;
                }

                if same_cocoa_origin
                    && same_logical_origin
                    && same_scale
                    && same_refresh
                    && same_name
                {
                    diff.resized.push(new_m.clone());
                } else {
                    diff.recreated.push(new_m.clone());
                }
            }
        }
    }

    diff
}

/// Enumerates all active macOS displays via `NSScreen::screens(mtm)` and returns
/// `(primary_height, mappings)` in normalized Quartz/`de-core` coordinates.
#[cfg(target_os = "macos")]
pub fn enumerate_monitors(mtm: objc2::MainThreadMarker) -> (f64, Vec<MacMonitorMapping>) {
    use objc2_app_kit::NSScreen;
    use objc2_core_graphics::{CGDirectDisplayID, CGDisplayCopyDisplayMode, CGDisplayMode};
    use objc2_foundation::{NSNumber, ns_string};

    let screens = NSScreen::screens(mtm);
    let count = screens.count();
    if count == 0 {
        return (0.0, Vec::new());
    }

    let primary_height = screens.objectAtIndex(0).frame().size.height;
    let screen_number_key = ns_string!("NSScreenNumber");
    let mut specs = Vec::with_capacity(count);

    for idx in 0..count {
        let screen = screens.objectAtIndex(idx);
        // Never call `NSScreen::CGDirectDisplayID()` (macOS 15+ only); always read
        // `"NSScreenNumber"` from `deviceDescription` for full macOS 13+ compatibility.
        let display_id: CGDirectDisplayID = screen
            .deviceDescription()
            .objectForKey(screen_number_key)
            .and_then(|obj| obj.downcast::<NSNumber>().ok())
            .map(|num| num.unsignedIntValue())
            .unwrap_or(0);

        let id = if display_id != 0 {
            u64::from(display_id)
        } else {
            (idx as u64).saturating_add(1)
        };

        let frame = screen.frame();
        let visible = screen.visibleFrame();
        let name = screen.localizedName().to_string();
        let backing_scale = screen.backingScaleFactor() as f32;
        let scale_override = std::env::var("DE_MACOS_RENDER_SCALE").ok();
        let scale_factor =
            resolve_macos_render_scale(backing_scale, scale_override.as_deref());
        let max_fps = screen.maximumFramesPerSecond();

        let mode_hz = if max_fps >= 1 || display_id == 0 {
            0.0
        } else {
            CGDisplayCopyDisplayMode(display_id)
                .map(|mode| CGDisplayMode::refresh_rate(Some(&mode)))
                .unwrap_or(0.0)
        };

        let refresh_hz = resolve_refresh_hz(max_fps, mode_hz);

        specs.push(MacMonitorSpec {
            id,
            name,
            cocoa_frame: [
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
            ],
            cocoa_visible_frame: [
                visible.origin.x,
                visible.origin.y,
                visible.size.width,
                visible.size.height,
            ],
            scale_factor,
            refresh_hz,
        });
    }

    let mappings = layout_macos_monitors(&specs, primary_height);
    (primary_height, mappings)
}

/// Observes `NSApplicationDidChangeScreenParametersNotification` on
/// `NSNotificationCenter::defaultCenter()` and sets a shared atomic dirty flag on display hotplug,
/// resolution change, or backing scale change.
#[cfg(target_os = "macos")]
pub struct ScreenChangeObserver {
    center: objc2::rc::Retained<objc2_foundation::NSNotificationCenter>,
    observer: objc2::rc::Retained<
        objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>,
    >,
}

#[cfg(target_os = "macos")]
impl std::fmt::Debug for ScreenChangeObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenChangeObserver")
            .finish_non_exhaustive()
    }
}

#[cfg(target_os = "macos")]
impl ScreenChangeObserver {
    /// Subscribes to `NSApplicationDidChangeScreenParametersNotification` and sets `dirty` to
    /// `true` whenever macOS reports a screen parameter change.
    pub fn new(dirty: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        use std::ptr::NonNull;
        use std::sync::atomic::Ordering;

        use block2::RcBlock;
        use objc2_app_kit::NSApplicationDidChangeScreenParametersNotification;
        use objc2_foundation::{NSNotification, NSNotificationCenter};

        let center = NSNotificationCenter::defaultCenter();
        let block: RcBlock<dyn Fn(NonNull<NSNotification>)> =
            RcBlock::new(move |_notification: NonNull<NSNotification>| {
                dirty.store(true, Ordering::Release);
            });

        // SAFETY:
        // - `NSApplicationDidChangeScreenParametersNotification` is a valid AppKit extern static.
        // - `obj` is `None` (observe from any sender) and `queue` is `None` (run synchronously on
        //   the posting thread).
        // - `block` only captures an `Arc<AtomicBool>` and is safe to call from any thread.
        let observer = unsafe {
            let name = NSApplicationDidChangeScreenParametersNotification;
            center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
        };

        Self { center, observer }
    }
}

#[cfg(target_os = "macos")]
impl Drop for ScreenChangeObserver {
    fn drop(&mut self) {
        let observer_obj: &objc2::runtime::AnyObject = self.observer.as_ref();
        // SAFETY: `self.observer` is the opaque token returned by
        // `addObserverForName_object_queue_usingBlock` on `self.center`.
        unsafe {
            self.center.removeObserver(observer_obj);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_retina_macbook_pro_2x_promotion_120hz() {
        let hz = resolve_refresh_hz(120, 0.0);
        assert!((hz - 120.0).abs() < 1e-4);

        let specs = [MacMonitorSpec {
            id: 1,
            name: "Built-in Retina Display".into(),
            cocoa_frame: [0.0, 0.0, 1512.0, 982.0],
            // Menu bar / notch 38 pt at top, Dock 64 pt at bottom.
            cocoa_visible_frame: [0.0, 64.0, 1512.0, 880.0],
            scale_factor: 2.0,
            refresh_hz: hz,
        }];

        let layout = layout_macos_monitors(&specs, 982.0);
        assert_eq!(layout.len(), 1);

        let m = &layout[0];
        assert_eq!(m.cocoa_frame, [0.0, 0.0, 1512.0, 982.0]);
        assert_eq!(m.quartz_bounds, [0, 0, 1512, 982]);
        assert_eq!(m.quartz_work_bounds, [0, 38, 1512, 918]);
        assert_eq!(m.monitor.id, 1);
        assert_eq!(m.monitor.name, "Built-in Retina Display");
        assert_eq!((m.monitor.x, m.monitor.y), (0, 0));
        assert_eq!((m.monitor.width, m.monitor.height), (3024, 1964));
        assert!((m.monitor.scale_factor - 2.0).abs() < 1e-4);
        assert!((m.monitor.refresh_hz - 120.0).abs() < 1e-4);
        assert!((m.monitor.logical_width() - 1512.0).abs() < 1e-3);
        assert!((m.monitor.logical_height() - 982.0).abs() < 1e-3);
    }

    #[test]
    fn external_monitors_above_left_and_right_geometry_and_round_trip() {
        let primary_h = 982.0;

        // Primary MacBook Pro (0, 0, 1512, 982)
        // Above: 1080p sitting directly above primary -> Cocoa y = 982, height = 1080 -> Quartz y = -1080
        // Left:  1440p sitting to the left aligned at top -> Cocoa x = -2560, y = 982 - 1440 = -458 -> Quartz (-2560, 0, 0, 1440)
        // Right: 1080p sitting to the right aligned at bottom -> Cocoa x = 1512, y = 0 -> Quartz (1512, -98, 3432, 982)
        let specs = [
            MacMonitorSpec {
                id: 1,
                name: "Built-in Retina Display".into(),
                cocoa_frame: [0.0, 0.0, 1512.0, 982.0],
                cocoa_visible_frame: [0.0, 0.0, 1512.0, 944.0],
                scale_factor: 2.0,
                refresh_hz: 120.0,
            },
            MacMonitorSpec {
                id: 2,
                name: "Top Display".into(),
                cocoa_frame: [0.0, 982.0, 1920.0, 1080.0],
                cocoa_visible_frame: [0.0, 982.0, 1920.0, 1055.0],
                scale_factor: 1.0,
                refresh_hz: 60.0,
            },
            MacMonitorSpec {
                id: 3,
                name: "Left Display".into(),
                cocoa_frame: [-2560.0, -458.0, 2560.0, 1440.0],
                cocoa_visible_frame: [-2560.0, -458.0, 2560.0, 1415.0],
                scale_factor: 1.0,
                refresh_hz: 144.0,
            },
            MacMonitorSpec {
                id: 4,
                name: "Right Display".into(),
                cocoa_frame: [1512.0, 0.0, 1920.0, 1080.0],
                cocoa_visible_frame: [1512.0, 0.0, 1920.0, 1055.0],
                scale_factor: 1.0,
                refresh_hz: 75.0,
            },
        ];

        let layout = layout_macos_monitors(&specs, primary_h);
        assert_eq!(layout.len(), 4);

        // Above monitor -> negative Quartz y
        assert_eq!(layout[1].quartz_bounds, [0, -1080, 1920, 0]);
        assert_eq!(layout[1].quartz_work_bounds, [0, -1055, 1920, 0]);
        assert_eq!((layout[1].monitor.x, layout[1].monitor.y), (0, -1080));

        // Left monitor -> negative Quartz x
        assert_eq!(layout[2].quartz_bounds, [-2560, 0, 0, 1440]);
        assert_eq!((layout[2].monitor.x, layout[2].monitor.y), (-2560, 0));

        // Right monitor -> positive Quartz x, negative Quartz top y
        assert_eq!(layout[3].quartz_bounds, [1512, -98, 3432, 982]);
        assert_eq!((layout[3].monitor.x, layout[3].monitor.y), (1512, -98));

        // Round-trip cocoa_rect_to_quartz <-> quartz_rect_to_cocoa for all monitors
        for m in &layout {
            let back = quartz_rect_to_cocoa(m.quartz_bounds, primary_h);
            assert_eq!(back, m.cocoa_frame);
            assert_eq!(cocoa_rect_to_quartz(back, primary_h), m.quartz_bounds);
        }

        // Point conversions: top-left of primary, top of above monitor, left monitor origin
        assert_eq!(cocoa_point_to_quartz(0.0, 982.0, primary_h), (0.0, 0.0));
        assert_eq!(cocoa_point_to_quartz(0.0, 0.0, primary_h), (0.0, 982.0));
        assert_eq!(
            cocoa_point_to_quartz(100.0, 2062.0, primary_h),
            (100.0, -1080.0)
        );
        assert_eq!(
            cocoa_point_to_quartz(-2560.0, 982.0, primary_h),
            (-2560.0, 0.0)
        );
    }

    #[test]
    fn mixed_dpi_retina_2x_and_1080p_1x() {
        let specs = [
            MacMonitorSpec {
                id: 10,
                name: "Built-in Retina Display".into(),
                cocoa_frame: [0.0, 0.0, 1512.0, 982.0],
                cocoa_visible_frame: [0.0, 0.0, 1512.0, 944.0],
                scale_factor: 2.0,
                refresh_hz: 120.0,
            },
            MacMonitorSpec {
                id: 20,
                name: "DELL U2419H".into(),
                cocoa_frame: [1512.0, -98.0, 1920.0, 1080.0],
                cocoa_visible_frame: [1512.0, -98.0, 1920.0, 1055.0],
                scale_factor: 1.0,
                refresh_hz: 60.0,
            },
        ];

        let layout = layout_macos_monitors(&specs, 982.0);
        assert_eq!(layout.len(), 2);

        // Primary Retina 2x: logical 1512x982, physical 3024x1964
        assert_eq!((layout[0].monitor.x, layout[0].monitor.y), (0, 0));
        assert_eq!((layout[0].monitor.width, layout[0].monitor.height), (3024, 1964));
        assert!((layout[0].monitor.scale_factor - 2.0).abs() < 1e-4);

        // External 1x: logical 1920x1080, physical 1920x1080, touching right edge at logical x=1512
        assert_eq!((layout[1].monitor.x, layout[1].monitor.y), (1512, 0));
        assert_eq!((layout[1].monitor.width, layout[1].monitor.height), (1920, 1080));
        assert!((layout[1].monitor.scale_factor - 1.0).abs() < 1e-4);
        assert_eq!(
            layout[0].monitor.x + layout[0].monitor.logical_width().round() as i32,
            layout[1].monitor.x
        );
    }

    #[test]
    fn duplicate_and_empty_monitor_names_are_deduplicated() {
        let specs = [
            MacMonitorSpec {
                id: 101,
                name: "Studio Display".into(),
                cocoa_frame: [0.0, 0.0, 2560.0, 1440.0],
                cocoa_visible_frame: [0.0, 0.0, 2560.0, 1415.0],
                scale_factor: 2.0,
                refresh_hz: 60.0,
            },
            MacMonitorSpec {
                id: 202,
                name: "Studio Display".into(),
                cocoa_frame: [2560.0, 0.0, 2560.0, 1440.0],
                cocoa_visible_frame: [2560.0, 0.0, 2560.0, 1415.0],
                scale_factor: 2.0,
                refresh_hz: 60.0,
            },
            MacMonitorSpec {
                id: 303,
                name: "".into(),
                cocoa_frame: [-1920.0, 0.0, 1920.0, 1080.0],
                cocoa_visible_frame: [-1920.0, 0.0, 1920.0, 1080.0],
                scale_factor: 1.0,
                refresh_hz: 60.0,
            },
            MacMonitorSpec {
                id: 404,
                name: "   ".into(),
                cocoa_frame: [-3840.0, 0.0, 1920.0, 1080.0],
                cocoa_visible_frame: [-3840.0, 0.0, 1920.0, 1080.0],
                scale_factor: 1.0,
                refresh_hz: 60.0,
            },
            MacMonitorSpec {
                id: 505,
                name: "Unique Monitor".into(),
                cocoa_frame: [5120.0, 0.0, 1920.0, 1080.0],
                cocoa_visible_frame: [5120.0, 0.0, 1920.0, 1080.0],
                scale_factor: 1.0,
                refresh_hz: 60.0,
            },
        ];

        let layout = layout_macos_monitors(&specs, 1440.0);
        assert_eq!(layout[0].monitor.name, "Studio Display #101");
        assert_eq!(layout[1].monitor.name, "Studio Display #202");
        assert_eq!(layout[2].monitor.name, "Display #303");
        assert_eq!(layout[3].monitor.name, "Display #404");
        assert_eq!(layout[4].monitor.name, "Unique Monitor");

        // Single empty-name monitor does not receive a `#id` suffix.
        let single = layout_macos_monitors(&specs[2..3], 1080.0);
        assert_eq!(single[0].monitor.name, "Display");
    }

    #[test]
    fn diff_macos_monitors_covers_unchanged_resized_recreated_added_and_removed() {
        let base = layout_macos_monitors(
            &[
                MacMonitorSpec {
                    id: 1,
                    name: "Built-in Retina Display".into(),
                    cocoa_frame: [0.0, 0.0, 1512.0, 982.0],
                    cocoa_visible_frame: [0.0, 64.0, 1512.0, 880.0],
                    scale_factor: 2.0,
                    refresh_hz: 120.0,
                },
                MacMonitorSpec {
                    id: 2,
                    name: "External".into(),
                    cocoa_frame: [1512.0, -98.0, 1920.0, 1080.0],
                    cocoa_visible_frame: [1512.0, -98.0, 1920.0, 1055.0],
                    scale_factor: 1.0,
                    refresh_hz: 60.0,
                },
            ],
            982.0,
        );

        // 1. Unchanged (including Dock/work-area-only change and sub-threshold Hz/scale jitter).
        let mut minor_only = base.clone();
        minor_only[0].quartz_work_bounds = [0, 38, 1512, 950];
        minor_only[0].monitor.refresh_hz = 120.3;
        minor_only[0].monitor.scale_factor = 2.005;
        assert!(diff_macos_monitors(&base, &minor_only).is_empty());

        // 2. Primary resized in place (same origin, scale, refresh, name); external shifted -> recreated.
        let resized_primary = layout_macos_monitors(
            &[
                MacMonitorSpec {
                    id: 1,
                    name: "Built-in Retina Display".into(),
                    cocoa_frame: [0.0, 0.0, 1728.0, 1117.0],
                    cocoa_visible_frame: [0.0, 64.0, 1728.0, 1015.0],
                    scale_factor: 2.0,
                    refresh_hz: 120.0,
                },
                MacMonitorSpec {
                    id: 2,
                    name: "External".into(),
                    cocoa_frame: [1728.0, 37.0, 1920.0, 1080.0],
                    cocoa_visible_frame: [1728.0, 37.0, 1920.0, 1055.0],
                    scale_factor: 1.0,
                    refresh_hz: 60.0,
                },
            ],
            1117.0,
        );
        let diff = diff_macos_monitors(&base, &resized_primary);
        assert!(!diff.is_empty());
        assert!(diff.removed.is_empty());
        assert!(diff.added.is_empty());
        assert_eq!(diff.resized.len(), 1);
        assert_eq!(diff.resized[0].monitor.id, 1);
        assert_eq!(
            (diff.resized[0].monitor.width, diff.resized[0].monitor.height),
            (3456, 2234)
        );
        assert_eq!(diff.recreated.len(), 1);
        assert_eq!(diff.recreated[0].monitor.id, 2);

        // 3. Scale change on #1 -> recreated, #2 unplugged -> removed, #3 plugged in -> added.
        let hotplug = layout_macos_monitors(
            &[
                MacMonitorSpec {
                    id: 1,
                    name: "Built-in Retina Display".into(),
                    cocoa_frame: [0.0, 0.0, 1512.0, 982.0],
                    cocoa_visible_frame: [0.0, 64.0, 1512.0, 880.0],
                    scale_factor: 1.0,
                    refresh_hz: 120.0,
                },
                MacMonitorSpec {
                    id: 3,
                    name: "LG UltraFine".into(),
                    cocoa_frame: [1512.0, -98.0, 2560.0, 1440.0],
                    cocoa_visible_frame: [1512.0, -98.0, 2560.0, 1415.0],
                    scale_factor: 2.0,
                    refresh_hz: 60.0,
                },
            ],
            982.0,
        );
        let diff2 = diff_macos_monitors(&base, &hotplug);
        assert_eq!(diff2.removed, vec![2]);
        assert!(diff2.resized.is_empty());
        assert_eq!(diff2.recreated.len(), 1);
        assert_eq!(diff2.recreated[0].monitor.id, 1);
        assert_eq!(diff2.added.len(), 1);
        assert_eq!(diff2.added[0].monitor.id, 3);

        // 4. Refresh rate change (> 0.5 Hz) on #1 -> recreated.
        let mut refresh_changed = base.clone();
        refresh_changed[0].monitor.refresh_hz = 60.0;
        let diff3 = diff_macos_monitors(&base, &refresh_changed);
        assert_eq!(diff3.recreated.len(), 1);
        assert_eq!(diff3.recreated[0].monitor.id, 1);
        assert!(diff3.resized.is_empty());
        assert!(diff3.added.is_empty());
        assert!(diff3.removed.is_empty());
    }

    #[test]
    fn resolve_refresh_and_scale_sanitization_edge_cases() {
        assert!((resolve_refresh_hz(120, 60.0) - 120.0).abs() < 1e-4);
        assert!((resolve_refresh_hz(0, 144.0) - 144.0).abs() < 1e-4);
        assert!((resolve_refresh_hz(-1, 0.0) - 60.0).abs() < 1e-4);
        assert!((resolve_refresh_hz(0, f64::NAN) - 60.0).abs() < 1e-4);
        assert!((resolve_refresh_hz(0, f64::INFINITY) - 60.0).abs() < 1e-4);

        assert!(layout_macos_monitors(&[], 982.0).is_empty());

        let edge = layout_macos_monitors(
            &[
                MacMonitorSpec {
                    id: 1,
                    name: "Invalid Scale".into(),
                    cocoa_frame: [0.0, 0.0, 800.0, 600.0],
                    cocoa_visible_frame: [0.0, 0.0, 800.0, 600.0],
                    scale_factor: f32::NAN,
                    refresh_hz: 0.0,
                },
                MacMonitorSpec {
                    id: 2,
                    name: "Tiny Scale".into(),
                    cocoa_frame: [800.0, 0.0, 800.0, 600.0],
                    cocoa_visible_frame: [800.0, 0.0, 800.0, 600.0],
                    scale_factor: 0.1,
                    refresh_hz: f32::NAN,
                },
            ],
            600.0,
        );
        assert!((edge[0].monitor.scale_factor - 1.0).abs() < 1e-4);
        assert_eq!((edge[0].monitor.width, edge[0].monitor.height), (800, 600));
        assert!((edge[0].monitor.refresh_hz - 60.0).abs() < 1e-4);

        assert!((edge[1].monitor.scale_factor - 0.25).abs() < 1e-4);
        assert_eq!((edge[1].monitor.width, edge[1].monitor.height), (200, 150));
        assert!((edge[1].monitor.refresh_hz - 60.0).abs() < 1e-4);
    }

    #[test]
    fn resolve_macos_render_scale_defaults_to_1x_on_retina_and_honors_overrides() {
        // Retina 2x defaults to 1.0x logical resolution (4x fewer pixels for smooth WindowServer).
        assert!((resolve_macos_render_scale(2.0, None) - 1.0).abs() < 1e-4);
        assert!((resolve_macos_render_scale(1.0, None) - 1.0).abs() < 1e-4);
        // Explicit env overrides for testing/high-DPI preference.
        assert!((resolve_macos_render_scale(2.0, Some("native")) - 2.0).abs() < 1e-4);
        assert!((resolve_macos_render_scale(2.0, Some("RETINA")) - 2.0).abs() < 1e-4);
        assert!((resolve_macos_render_scale(2.0, Some("1.5")) - 1.5).abs() < 1e-4);
        assert!((resolve_macos_render_scale(2.0, Some("4.0")) - 2.0).abs() < 1e-4);
        assert!((resolve_macos_render_scale(2.0, Some("invalid")) - 1.0).abs() < 1e-4);
    }
}
