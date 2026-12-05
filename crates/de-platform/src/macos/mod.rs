//! macOS platform backend (click-through transparent `NSPanel` + `CAMetalLayer`,
//! `NSScreen`, `CGWindowListCopyWindowInfo`, `NSEvent`, `IOKit`, `LaunchAgents`, `tray-icon`,
//! and `ImageIO` wallpaper decoding).

pub mod autostart;
pub mod backdrop;
pub mod diagnose;
pub mod monitors;
pub mod permissions;
pub mod session;
pub mod tracking;
pub mod tray;

pub use backdrop::{
    MACOS_LIVE_CAPTURE_UNSUPPORTED_REASON, evaluate_macos_live_capture_policy,
    is_supported_macos_wallpaper_path, is_unsupported_wallpaper_extension,
};
pub use diagnose::{
    DIAGNOSE_LOG_TAIL_LINES, format_log_tail, is_app_translocated_path, macos_logs_dir,
    run_macos_diagnostics,
};
pub use monitors::{
    MacMonitorLayoutDiff, MacMonitorMapping, MacMonitorSpec, cocoa_point_to_quartz,
    cocoa_rect_to_quartz, diff_macos_monitors, layout_macos_monitors, quartz_rect_to_cocoa,
    resolve_macos_render_scale, resolve_refresh_hz,
};
pub use permissions::{MacPermissionsStatus, check_permissions};
pub use session::{MacSessionEvent, power_source_type_to_on_battery};
pub use tracking::{
    InputStateMachine, InputTransitions, RawMacWindowInfo, build_window_rects,
    is_macos_fullscreen, is_macos_maximized, is_macos_shell_owner, is_settings_window_at,
    resolve_macos_app_class, should_track_macos_window,
};
pub use tray::format_tray_tooltip;

/// Default overlay window level (`kCGMainMenuWindowLevel - 1 = 23`), sitting above normal
/// windows and Dock while keeping macOS 26/27 Liquid Glass Menu Bar text crisp above the snow.
pub const DEFAULT_MACOS_WINDOW_LEVEL: i64 = 23;

/// Parses an optional `DE_MACOS_WINDOW_LEVEL` environment override into a macOS window level.
pub fn parse_window_level_override(val: Option<&str>) -> i64 {
    let Some(raw) = val else {
        return DEFAULT_MACOS_WINDOW_LEVEL;
    };
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "" => DEFAULT_MACOS_WINDOW_LEVEL,
        "floating" => 3,
        "dock" => 21,
        "below-menubar" | "below_menubar" | "menubar-below" => 23,
        "status" | "above-menubar" | "above_menubar" => 25,
        "popup" => 101,
        "screensaver" => 1000,
        other => other.parse::<i64>().unwrap_or(DEFAULT_MACOS_WINDOW_LEVEL),
    }
}

/// Maps `show_in_screenshots` to `NSWindowSharingType` raw value (`0` = None, `1` = ReadOnly).
pub const fn sharing_type_for_screenshots(show_in_screenshots: bool) -> u64 {
    if show_in_screenshots { 1 } else { 0 }
}

#[cfg(target_os = "macos")]
mod appkit_impl {
    use std::collections::HashMap;
    use std::ptr::NonNull;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use de_core::config::SceneConfig;
    use de_core::presets::PresetKind;
    use de_core::types::{CursorState, Language, MonitorInfo, SessionBackend, WindowRect};
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::ProtocolObject;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType,
        NSColor, NSEventMask, NSPanel, NSView, NSWindowCollectionBehavior, NSWindowLevel,
        NSWindowSharingType, NSWindowStyleMask,
    };
    use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
    use objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
    };
    use objc2_quartz_core::{CALayer, CAMetalLayer};
    use raw_window_handle::{
        AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    use super::backdrop::{MacOSBackdropManager, query_primary_wallpaper_path};
    use super::monitors::{
        MacMonitorMapping, ScreenChangeObserver, diff_macos_monitors, enumerate_monitors,
    };
    use super::session::{MacSessionEvent, MacSessionObserver, query_on_battery};
    use super::tracking::{MacInputTracker, enumerate_windows, is_settings_window_at};
    use super::tray::MacOSTray;
    use super::{parse_window_level_override, sharing_type_for_screenshots};
    use crate::{OverlayBackend, OverlayEvent, OverlayTarget, PlatformError, TrayCommand};

    const BUNDLE_IDENTIFIER: &str = "org.desktopeffects.desktopeffects";
    const DISPLAY_RECONCILE_DEBOUNCE: Duration = Duration::from_millis(150);
    const WINDOW_POLL_INTERVAL: Duration = Duration::from_millis(80);
    const BATTERY_POLL_INTERVAL: Duration = Duration::from_secs(2);
    const WALLPAPER_POLL_INTERVAL: Duration = Duration::from_secs(15);
    const MAX_COCOA_EVENTS_PER_TICK: usize = 256;

    define_class!(
        /// Minimal `NSApplicationDelegate` handling Finder/Spotlight reopen events so
        /// double-clicking `DesktopEffects.app` while already running opens the Settings window
        /// (essential on notched MacBooks where crowded Menu Bars can hide status items).
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "DesktopEffectsAppDelegate"]
        #[ivars = Arc<AtomicBool>]
        struct DesktopEffectsAppDelegate;

        unsafe impl NSObjectProtocol for DesktopEffectsAppDelegate {}

        unsafe impl NSApplicationDelegate for DesktopEffectsAppDelegate {
            #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
            fn application_should_handle_reopen(
                &self,
                _sender: &NSApplication,
                _has_visible_windows: bool,
            ) -> bool {
                self.ivars().store(true, Ordering::Release);
                true
            }
        }
    );

    impl DesktopEffectsAppDelegate {
        fn new(mtm: MainThreadMarker, reopen_flag: Arc<AtomicBool>) -> Retained<Self> {
            let this = mtm.alloc::<Self>().set_ivars(reopen_flag);
            // SAFETY: Superclass `NSObject::init` is always safe to call on an allocated instance.
            unsafe { msg_send![super(this), init] }
        }
    }

    fn ns_window_sharing_type(show_in_screenshots: bool) -> NSWindowSharingType {
        if sharing_type_for_screenshots(show_in_screenshots) != 0 {
            NSWindowSharingType::ReadOnly
        } else {
            NSWindowSharingType::None
        }
    }

    fn cocoa_frame_to_ns_rect(frame: [f64; 4]) -> NSRect {
        NSRect::new(
            NSPoint::new(frame[0], frame[1]),
            NSSize::new(frame[2].max(1.0), frame[3].max(1.0)),
        )
    }

    struct MacOverlayWindow {
        monitor: MonitorInfo,
        panel: Retained<NSPanel>,
        content_view: Retained<NSView>,
        metal_layer: Retained<CAMetalLayer>,
        wallpaper: Option<Box<MacOverlayWindow>>,
    }

    impl MacOverlayWindow {
        fn panels(&self) -> impl Iterator<Item = &Self> {
            std::iter::once(self).chain(self.wallpaper.as_deref())
        }

        fn close(&self) {
            for win in self.panels() {
                win.panel.orderOut(None);
                win.panel.close();
            }
        }

        fn window_handle(&self) -> RawWindowHandle {
            RawWindowHandle::AppKit(AppKitWindowHandle::new(
                NonNull::from(&*self.content_view).cast(),
            ))
        }
    }

    fn create_overlay_window(
        mtm: MainThreadMarker,
        mapping: &MacMonitorMapping,
        window_level: i64,
        show_in_screenshots: bool,
    ) -> Result<MacOverlayWindow, PlatformError> {
        let content_rect = cocoa_frame_to_ns_rect(mapping.cocoa_frame);
        let style_mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            content_rect,
            style_mask,
            NSBackingStoreType::Buffered,
            false,
        );

        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setIgnoresMouseEvents(true);
        // Critical: NSPanel defaults to hiding whenever the app deactivates.
        panel.setHidesOnDeactivate(false);
        // SAFETY: `Retained<NSPanel>` owns the panel lifetime; disabling release-on-close
        // prevents a double-release when `close()` is called prior to dropping `Retained`.
        unsafe {
            panel.setReleasedWhenClosed(false);
        }
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setLevel(window_level as NSWindowLevel);
        panel.setSharingType(ns_window_sharing_type(show_in_screenshots));

        let content_view = panel.contentView().ok_or_else(|| {
            panel.orderOut(None);
            panel.close();
            PlatformError::InitFailed(format!(
                "overlay NSPanel for monitor {} has no contentView",
                mapping.monitor.name
            ))
        })?;

        let metal_layer = CAMetalLayer::new();
        metal_layer.setOpaque(false);
        metal_layer.setContentsScale(f64::from(mapping.monitor.scale_factor));
        // AppKit layer-hosting contract: `setLayer:` MUST be called BEFORE `setWantsLayer(true)`.
        let ca_layer: &CALayer = &metal_layer;
        content_view.setLayer(Some(ca_layer));
        content_view.setWantsLayer(true);

        panel.orderFrontRegardless();

        Ok(MacOverlayWindow {
            monitor: mapping.monitor.clone(),
            panel,
            content_view,
            metal_layer,
            wallpaper: None,
        })
    }

    fn create_monitor_windows(
        mtm: MainThreadMarker,
        mapping: &MacMonitorMapping,
        window_level: i64,
        show_in_screenshots: bool,
    ) -> Result<MacOverlayWindow, PlatformError> {
        let mut overlay = create_overlay_window(mtm, mapping, window_level, show_in_screenshots)?;
        // WindowServer clips wallpaper ice against windows and desktop icons in the same frame.
        let wallpaper_level =
            i64::from(CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey)) + 1;
        match create_overlay_window(mtm, mapping, wallpaper_level, show_in_screenshots) {
            Ok(wallpaper) => overlay.wallpaper = Some(Box::new(wallpaper)),
            Err(err) => tracing::warn!(
                ?err,
                "Could not create wallpaper panel; using overlay cutouts"
            ),
        }
        Ok(overlay)
    }

    /// Native macOS overlay backend backed by borderless click-through `NSPanel`s + `CAMetalLayer`.
    pub struct MacOSOverlayBackend {
        mtm: MainThreadMarker,
        app: Retained<NSApplication>,
        reopen_requested: Arc<AtomicBool>,
        _app_delegate: Retained<DesktopEffectsAppDelegate>,
        window_level: i64,
        show_in_screenshots: bool,
        primary_height: f64,
        monitors: Vec<MacMonitorMapping>,
        windows: HashMap<u64, MacOverlayWindow>,
        pending_destroy: HashMap<u64, MacOverlayWindow>,
        screen_dirty: Arc<AtomicBool>,
        _screen_observer: ScreenChangeObserver,
        pending_display_reconcile: Option<Instant>,
        session_observer: MacSessionObserver,
        input: MacInputTracker,
        last_emitted_cursor: Option<CursorState>,
        last_cursor_time: Instant,
        current_pid: i32,
        pid_cache: HashMap<i32, Option<String>>,
        latest_windows: Vec<WindowRect>,
        last_window_poll: Instant,
        last_on_battery: bool,
        initial_battery_pending: bool,
        last_battery_poll: Instant,
        last_wallpaper_poll: Instant,
        tray: Option<MacOSTray>,
        backdrop: MacOSBackdropManager,
    }

    impl MacOSOverlayBackend {
        /// Initializes `NSApplication` in Accessory mode, creates one transparent `NSPanel` +
        /// `CAMetalLayer` per display, and starts session/display/tray/wallpaper observers.
        pub fn connect(initial_preset: PresetKind, language: Language) -> Result<Self, PlatformError> {
            let mtm = MainThreadMarker::new().ok_or_else(|| {
                PlatformError::InitFailed(
                    "macOS overlay backend must initialize on the main thread".to_string(),
                )
            })?;

            autoreleasepool(|_| {
                let app = NSApplication::sharedApplication(mtm);
                let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
                let reopen_requested = Arc::new(AtomicBool::new(false));
                let app_delegate =
                    DesktopEffectsAppDelegate::new(mtm, Arc::clone(&reopen_requested));
                app.setDelegate(Some(ProtocolObject::from_ref(&*app_delegate)));
                app.finishLaunching();

                // Best-effort bundle identifier registration for desktop notifications;
                // ignored when running as a standalone binary outside `.app`.
                let _ = notify_rust::set_application(BUNDLE_IDENTIFIER);

                let window_level_env = std::env::var("DE_MACOS_WINDOW_LEVEL").ok();
                let window_level = parse_window_level_override(window_level_env.as_deref());
                let show_in_screenshots = false;

                let (primary_height, monitors) = enumerate_monitors(mtm);
                let mut windows = HashMap::with_capacity(monitors.len());

                for mapping in &monitors {
                    match create_monitor_windows(mtm, mapping, window_level, show_in_screenshots) {
                        Ok(win) => {
                            windows.insert(mapping.monitor.id, win);
                        }
                        Err(err) => {
                            for (_, win) in windows.drain() {
                                win.close();
                            }
                            return Err(err);
                        }
                    }
                }

                let screen_dirty = Arc::new(AtomicBool::new(false));
                let screen_observer = ScreenChangeObserver::new(Arc::clone(&screen_dirty));
                let session_observer = MacSessionObserver::new();
                let input = MacInputTracker::new();

                let tray = match MacOSTray::new(initial_preset, language) {
                    Ok(tray) => Some(tray),
                    Err(err) => {
                        tracing::warn!(
                            ?err,
                            "Failed to initialize macOS menu bar tray icon; continuing without tray"
                        );
                        None
                    }
                };

                let initial_wallpaper = query_primary_wallpaper_path(mtm);
                let backdrop = MacOSBackdropManager::start(initial_wallpaper);

                let initial_on_battery = query_on_battery().unwrap_or(false);
                let now = Instant::now();

                tracing::info!(
                    monitors = monitors.len(),
                    window_level,
                    on_battery = initial_on_battery,
                    "Initialized macOS Metal overlay backend"
                );

                Ok(Self {
                    mtm,
                    app,
                    reopen_requested,
                    _app_delegate: app_delegate,
                    window_level,
                    show_in_screenshots,
                    primary_height,
                    monitors,
                    windows,
                    pending_destroy: HashMap::new(),
                    screen_dirty,
                    _screen_observer: screen_observer,
                    pending_display_reconcile: None,
                    session_observer,
                    input,
                    last_emitted_cursor: None,
                    last_cursor_time: now,
                    current_pid: std::process::id() as i32,
                    pid_cache: HashMap::new(),
                    latest_windows: Vec::new(),
                    last_window_poll: now.checked_sub(WINDOW_POLL_INTERVAL).unwrap_or(now),
                    last_on_battery: initial_on_battery,
                    initial_battery_pending: initial_on_battery,
                    last_battery_poll: now,
                    last_wallpaper_poll: now,
                    tray,
                    backdrop,
                })
            })
        }

        fn make_target(&self, win: &MacOverlayWindow) -> OverlayTarget {
            OverlayTarget {
                monitor: win.monitor.clone(),
                display_handle: RawDisplayHandle::AppKit(AppKitDisplayHandle::new()),
                window_handle: win.window_handle(),
                wallpaper_window_handle: win
                    .wallpaper
                    .as_deref()
                    .map(MacOverlayWindow::window_handle),
            }
        }

        fn refresh_wallpaper(&mut self) {
            let path = query_primary_wallpaper_path(self.mtm);
            self.backdrop.notify_wallpaper_path(path);
            self.last_wallpaper_poll = Instant::now();
        }

        fn reconcile_monitors(&mut self, events: &mut Vec<OverlayEvent>) {
            let (new_primary_height, new_monitors) = enumerate_monitors(self.mtm);
            let diff = diff_macos_monitors(&self.monitors, &new_monitors);
            let topology_changed = self.monitors != new_monitors
                || (self.primary_height - new_primary_height).abs() > 0.5;
            self.primary_height = new_primary_height;
            self.monitors = new_monitors;

            self.refresh_wallpaper();

            if !topology_changed && diff.is_empty() {
                return;
            }

            if !diff.is_empty() {
                tracing::info!(
                    removed = diff.removed.len(),
                    resized = diff.resized.len(),
                    recreated = diff.recreated.len(),
                    added = diff.added.len(),
                    "Reconciling macOS display topology change"
                );
            }

            // Retire removed and recreated panels first into `pending_destroy` until
            // the render worker stops and `ack_surface_destroyed` is called.
            for id in diff
                .removed
                .iter()
                .copied()
                .chain(diff.recreated.iter().map(|m| m.monitor.id))
            {
                if let Some(old_win) = self.windows.remove(&id) {
                    if let Some(stale) = self.pending_destroy.insert(id, old_win) {
                        stale.close();
                    }
                    events.push(OverlayEvent::SurfaceRemoved { monitor_id: id });
                }
            }

            // Resize in-place panels on the main thread FIRST, then notify render workers.
            for mapping in diff.resized {
                let id = mapping.monitor.id;
                if let Some(win) = self.windows.get_mut(&id) {
                    let new_rect = cocoa_frame_to_ns_rect(mapping.cocoa_frame);
                    for panel in win.panels() {
                        panel.panel.setFrame_display(new_rect, true);
                        panel
                            .metal_layer
                            .setContentsScale(f64::from(mapping.monitor.scale_factor));
                    }
                    win.monitor = mapping.monitor.clone();
                    events.push(OverlayEvent::SurfaceResized {
                        monitor_id: id,
                        width: mapping.monitor.width,
                        height: mapping.monitor.height,
                        scale_factor: mapping.monitor.scale_factor,
                    });
                }
            }

            for mapping in diff.recreated.into_iter().chain(diff.added) {
                let id = mapping.monitor.id;
                match create_monitor_windows(
                    self.mtm,
                    &mapping,
                    self.window_level,
                    self.show_in_screenshots,
                ) {
                    Ok(new_win) => {
                        let target = self.make_target(&new_win);
                        self.windows.insert(id, new_win);
                        events.push(OverlayEvent::SurfaceReady(target));
                    }
                    Err(err) => {
                        tracing::error!(
                            ?err,
                            monitor_id = id,
                            "Failed to create macOS overlay panel after display change"
                        );
                    }
                }
            }
        }
    }

    impl OverlayBackend for MacOSOverlayBackend {
        fn backend_kind(&self) -> SessionBackend {
            SessionBackend::MacOS
        }

        fn overlay_targets(&self) -> Vec<OverlayTarget> {
            self.windows.values().map(|w| self.make_target(w)).collect()
        }

        fn pump_events(&mut self) -> Result<Vec<OverlayEvent>, PlatformError> {
            autoreleasepool(|_| {
                let mut events = Vec::new();

                // 1. Drain Cocoa events without blocking so Menu Bar (`tray-icon`),
                //    `NSMenu`, and notification centers stay responsive.
                let distant_past = NSDate::distantPast();
                // SAFETY: `NSDefaultRunLoopMode` is an immutable Foundation extern static.
                let run_loop_mode = unsafe { NSDefaultRunLoopMode };
                for _ in 0..MAX_COCOA_EVENTS_PER_TICK {
                    let Some(event) = self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
                        NSEventMask::Any,
                        Some(&distant_past),
                        run_loop_mode,
                        true,
                    ) else {
                        break;
                    };
                    self.app.sendEvent(&event);
                }

                // 1b. Handle Finder/Spotlight double-click reopen -> open Settings window.
                if self.reopen_requested.swap(false, Ordering::AcqRel) {
                    tracing::info!("macOS app reopen event received; opening Settings");
                    events.push(OverlayEvent::TrayCommand(TrayCommand::OpenSettings));
                }

                // 2. Drain macOS session lifecycle events (lock/unlock, wake, power off).
                let mut wallpaper_dirty = false;
                for session_ev in self.session_observer.drain_events() {
                    match session_ev {
                        MacSessionEvent::ScreenLocked(locked) => {
                            events.push(OverlayEvent::ScreenLockedChanged(locked));
                        }
                        MacSessionEvent::DisplayTopologyMayHaveChanged => {
                            self.screen_dirty.store(true, Ordering::Release);
                            wallpaper_dirty = true;
                        }
                        MacSessionEvent::SessionEnding => {
                            tracing::info!("macOS session ending; requesting graceful shutdown");
                            events.push(OverlayEvent::TrayCommand(TrayCommand::Quit));
                        }
                    }
                }
                if wallpaper_dirty {
                    self.refresh_wallpaper();
                }

                // 3. Debounce display topology changes (150 ms) before reconciling panels.
                if self.screen_dirty.swap(false, Ordering::AcqRel) {
                    self.pending_display_reconcile = Some(Instant::now());
                }
                if let Some(since) = self.pending_display_reconcile
                    && since.elapsed() >= DISPLAY_RECONCILE_DEBOUNCE
                {
                    self.pending_display_reconcile = None;
                    self.reconcile_monitors(&mut events);
                }

                // 4. Poll global cursor & optional Accessibility-gated click/snowball state.
                let now = Instant::now();
                let dt = now.duration_since(self.last_cursor_time).as_secs_f32();
                self.last_cursor_time = now;
                let (cursor, transitions) = self.input.poll(self.primary_height, dt);
                if self.last_emitted_cursor != Some(cursor) {
                    self.last_emitted_cursor = Some(cursor);
                    events.push(OverlayEvent::CursorUpdated(cursor));
                }
                if transitions.left_clicked
                    && !is_settings_window_at(cursor.x, cursor.y, &self.latest_windows, None)
                {
                    events.push(OverlayEvent::LeftClick {
                        x: cursor.x,
                        y: cursor.y,
                    });
                }
                if transitions.pickup_snowball {
                    events.push(OverlayEvent::PickupSnowball);
                }
                if transitions.release_snowball {
                    events.push(OverlayEvent::ReleaseSnowball);
                }

                // 5. Poll on-screen windows every 33 ms (~30 Hz).
                if self.last_window_poll.elapsed() >= WINDOW_POLL_INTERVAL {
                    self.last_window_poll = Instant::now();
                    let windows =
                        enumerate_windows(&self.monitors, self.current_pid, &mut self.pid_cache);
                    self.latest_windows = windows.clone();
                    events.push(OverlayEvent::WindowsUpdated(windows));
                }

                // 6. Emit initial on-battery state on first tick if true, then poll every 2 s.
                if std::mem::take(&mut self.initial_battery_pending) {
                    events.push(OverlayEvent::BatteryChanged(true));
                } else if self.last_battery_poll.elapsed() >= BATTERY_POLL_INTERVAL {
                    self.last_battery_poll = Instant::now();
                    let on_battery = query_on_battery().unwrap_or(false);
                    if on_battery != self.last_on_battery {
                        self.last_on_battery = on_battery;
                        events.push(OverlayEvent::BatteryChanged(on_battery));
                    }
                }

                // 7. Refresh primary wallpaper path every 15 s on the main thread.
                if self.last_wallpaper_poll.elapsed() >= WALLPAPER_POLL_INTERVAL {
                    self.refresh_wallpaper();
                }

                // 8. Drain Menu Bar tray commands and asynchronous wallpaper/backdrop updates.
                if let Some(tray) = &self.tray {
                    events.extend(tray.drain_events());
                }
                self.backdrop.drain_events(&mut events);

                Ok(events)
            })
        }

        fn sync_tray_state(&self, paused: bool, preset: PresetKind) {
            if let Some(tray) = &self.tray {
                tray.sync_state(paused, preset);
            }
        }

        fn sync_tray_scene(&self, scene: &SceneConfig) {
            if let Some(tray) = &self.tray {
                tray.sync_scene(scene);
            }
        }

        fn sync_tray_effects(&self, garland: bool, sound: bool) {
            if let Some(tray) = &self.tray {
                tray.sync_effects(garland, sound);
            }
        }

        fn sync_tray_language(&mut self, language: Language) {
            if let Some(tray) = &mut self.tray {
                tray.set_language(language);
            }
        }

        fn set_show_in_screenshots(&mut self, show: bool) {
            self.show_in_screenshots = show;
            let sharing = ns_window_sharing_type(show);
            for win in self.windows.values().flat_map(MacOverlayWindow::panels) {
                win.panel.setSharingType(sharing);
            }
            self.backdrop.set_show_in_screenshots(show);
        }

        fn set_live_capture(&mut self, enabled: bool, fps: u32, show_in_screenshots: bool) {
            if self.show_in_screenshots != show_in_screenshots {
                self.set_show_in_screenshots(show_in_screenshots);
            }
            self.backdrop
                .set_live_capture(enabled, fps, show_in_screenshots);
        }

        fn ack_surface_destroyed(&mut self, monitor_id: u64) {
            if let Some(win) = self.pending_destroy.remove(&monitor_id) {
                autoreleasepool(|_| {
                    win.close();
                });
            }
        }
    }

    impl Drop for MacOSOverlayBackend {
        fn drop(&mut self) {
            autoreleasepool(|_| {
                self.app.setDelegate(None);
                for (_, win) in self.windows.drain().chain(self.pending_destroy.drain()) {
                    win.close();
                }
            });
        }
    }
}

#[cfg(target_os = "macos")]
pub use appkit_impl::MacOSOverlayBackend;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_window_level_override_handles_presets_numbers_and_fallbacks() {
        assert_eq!(parse_window_level_override(None), DEFAULT_MACOS_WINDOW_LEVEL);
        assert_eq!(
            parse_window_level_override(Some("")),
            DEFAULT_MACOS_WINDOW_LEVEL
        );
        assert_eq!(
            parse_window_level_override(Some("   ")),
            DEFAULT_MACOS_WINDOW_LEVEL
        );
        assert_eq!(parse_window_level_override(Some("floating")), 3);
        assert_eq!(parse_window_level_override(Some("  FLOATING ")), 3);
        assert_eq!(parse_window_level_override(Some("dock")), 21);
        assert_eq!(parse_window_level_override(Some("below-menubar")), 23);
        assert_eq!(parse_window_level_override(Some("below_menubar")), 23);
        assert_eq!(parse_window_level_override(Some("menubar-below")), 23);
        assert_eq!(parse_window_level_override(Some("status")), 25);
        assert_eq!(parse_window_level_override(Some("above-menubar")), 25);
        assert_eq!(parse_window_level_override(Some("above_menubar")), 25);
        assert_eq!(parse_window_level_override(Some("popup")), 101);
        assert_eq!(parse_window_level_override(Some("screensaver")), 1000);
        assert_eq!(parse_window_level_override(Some("42")), 42);
        assert_eq!(parse_window_level_override(Some("-5")), -5);
        assert_eq!(
            parse_window_level_override(Some("not-a-level")),
            DEFAULT_MACOS_WINDOW_LEVEL
        );
    }

    #[test]
    fn sharing_type_for_screenshots_maps_none_and_read_only() {
        assert_eq!(sharing_type_for_screenshots(false), 0);
        assert_eq!(sharing_type_for_screenshots(true), 1);
    }
}
