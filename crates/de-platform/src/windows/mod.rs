//! Windows platform backend (click-through DirectComposition windows,
//! `EnumWindows` + `DWMWA_EXTENDED_FRAME_BOUNDS`, `GetCursorPos`, `GetSystemPowerStatus`, `tray-icon`).

#[cfg(target_os = "windows")]
pub mod autostart;
pub mod backdrop;
pub mod monitors;
#[cfg(target_os = "windows")]
mod session;
#[cfg(target_os = "windows")]
mod toast;
pub mod tracking;
#[cfg(target_os = "windows")]
mod tray;

pub use monitors::{
    MonitorLayoutDiff, Win32MonitorMapping, Win32MonitorSpec, diff_win32_monitors,
    layout_win32_monitors, monitor_from_win32_bounds, normalize_win32_rect,
    physical_point_to_logical, physical_rect_to_logical,
};
pub use tracking::{
    assign_bottom_up_z_order, extract_exe_name, is_win32_fullscreen, is_win32_shell_class,
    should_track_win32_window,
};

/// Win32 `SetWindowDisplayAffinity` value for normal capture visibility (`WDA_NONE`).
pub const WIN32_DISPLAY_AFFINITY_NONE: u32 = 0x0000_0000;
/// Win32 `SetWindowDisplayAffinity` value excluding the window from capture (`WDA_EXCLUDEFROMCAPTURE`).
pub const WIN32_DISPLAY_AFFINITY_EXCLUDE_FROM_CAPTURE: u32 = 0x0000_0011;

/// Computes Win32 extended window style flags for a topmost, click-through, toolwindow overlay.
///
/// `WS_EX_LAYERED` is intentionally kept alongside `WS_EX_NOREDIRECTIONBITMAP`: on Windows 10/11,
/// `WS_EX_TRANSPARENT` only enables cross-process click-through hit-testing on layered windows,
/// while DirectComposition (`wgpu` DXGI swapchain) still composites directly without a GDI
/// redirection surface.
pub const fn overlay_ex_style_flags() -> u32 {
    // WS_EX_TOPMOST (0x8) | WS_EX_TRANSPARENT (0x20) | WS_EX_TOOLWINDOW (0x80)
    // | WS_EX_LAYERED (0x80000) | WS_EX_NOREDIRECTIONBITMAP (0x200000) | WS_EX_NOACTIVATE (0x08000000)
    0x0000_0008 | 0x0000_0020 | 0x0000_0080 | 0x0008_0000 | 0x0020_0000 | 0x0800_0000
}

/// Validates that an external URL uses an explicit `http://` or `https://` scheme before
/// handing it to `ShellExecuteW`, preventing local file/command execution via untrusted strings.
pub fn is_allowed_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("https://") && trimmed.len() > "https://".len())
        || (lower.starts_with("http://") && trimmed.len() > "http://".len())
}

/// Returns the `SetWindowDisplayAffinity` flag matching `show_in_screenshots`.
pub const fn display_affinity_for_screenshots(show_in_screenshots: bool) -> u32 {
    if show_in_screenshots {
        WIN32_DISPLAY_AFFINITY_NONE
    } else {
        WIN32_DISPLAY_AFFINITY_EXCLUDE_FROM_CAPTURE
    }
}

/// Converts Win32 `SYSTEM_POWER_STATUS::ACLineStatus` (`0` = offline/battery, `1` = online/AC, `255` = unknown)
/// into `on_battery` boolean.
pub const fn ac_line_status_to_on_battery(ac_line_status: u8) -> bool {
    ac_line_status == 0
}

#[cfg(target_os = "windows")]
mod win32_impl {
    use std::collections::HashMap;
    use std::num::NonZeroIsize;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use de_core::config::SceneConfig;
    use de_core::policy::update_cursor_velocity;
    use de_core::presets::PresetKind;
    use de_core::types::{CursorState, Language, MonitorInfo, SessionBackend};
    use raw_window_handle::{
        RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
    };
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, PROCESS_PER_MONITOR_DPI_AWARE,
        SetProcessDpiAwareness, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VIRTUAL_KEY, VK_LBUTTON, VK_RBUTTON, VK_SHIFT,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GA_ROOT, GetAncestor,
        GetCursorPos, GetSystemMetrics, HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW,
        RegisterClassExW, SM_SWAPBUTTON, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_NOACTIVATE,
        SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
        TranslateMessage, WINDOW_DISPLAY_AFFINITY, WINDOW_EX_STYLE, WM_DISPLAYCHANGE,
        WM_DPICHANGED, WNDCLASSEXW, WS_POPUP, WindowFromPoint,
    };
    use windows::core::{PCWSTR, w};

    use super::backdrop::WindowsBackdropManager;
    use super::monitors::{
        Win32MonitorMapping, diff_win32_monitors, enumerate_monitors, physical_point_to_logical,
    };
    use super::session::{SessionWindow, SessionWindowEvent};
    use super::tracking::win32::{enumerate_windows, is_settings_window};
    use super::tray::Win32Tray;
    use super::{
        ac_line_status_to_on_battery, display_affinity_for_screenshots, is_allowed_external_url,
        overlay_ex_style_flags,
    };
    use crate::{OverlayBackend, OverlayEvent, OverlayTarget, PlatformError, TrayCommand};

    /// Attaches to the parent console when launched interactively from a terminal under
    /// `windows_subsystem = "windows"`, while preserving already-redirected stdout/stderr
    /// pipes (such as `Command::output()` in CI or the self-updater smoke test).
    pub fn attach_parent_console_if_needed() {
        unsafe {
            let stdout_unattached = GetStdHandle(STD_OUTPUT_HANDLE)
                .map(|h| h.is_invalid() || GetFileType(h) == FILE_TYPE_UNKNOWN)
                .unwrap_or(true);
            let stderr_unattached = GetStdHandle(STD_ERROR_HANDLE)
                .map(|h| h.is_invalid() || GetFileType(h) == FILE_TYPE_UNKNOWN)
                .unwrap_or(true);
            if stdout_unattached && stderr_unattached {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    /// Opens an `http://` or `https://` URL via Win32 `ShellExecuteW` without spawning `cmd.exe`.
    pub(crate) fn open_url_win32(url: &str) {
        let trimmed = url.trim();
        if !is_allowed_external_url(trimmed) {
            tracing::warn!(%url, "Refusing to open URL with unsupported scheme");
            return;
        }
        let wide: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        let ret = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (ret.0 as isize) <= 32 {
            tracing::warn!(code = ret.0 as isize, %url, "ShellExecuteW failed to open URL");
        }
    }

    const OVERLAY_CLASS_NAME: PCWSTR = w!("DesktopEffectsOverlayClass");
    const DISPLAY_RECONCILE_DEBOUNCE: Duration = Duration::from_millis(150);

    static OVERLAY_DISPLAY_CHANGED: AtomicBool = AtomicBool::new(false);

    struct Win32OverlayWindow {
        monitor: MonitorInfo,
        hwnd: HWND,
        excluded_from_capture: bool,
    }

    pub struct WindowsOverlayBackend {
        hinstance: isize,
        monitors: Vec<Win32MonitorMapping>,
        windows: HashMap<u64, Win32OverlayWindow>,
        pending_destroy: HashMap<u64, Win32OverlayWindow>,
        session: SessionWindow,
        pending_display_reconcile: Option<Instant>,
        show_in_screenshots: bool,
        backdrop: WindowsBackdropManager,
        current_pid: u32,
        current_exe_name: Option<String>,
        pid_exe_cache: HashMap<u32, Option<String>>,
        prev_cursor: CursorState,
        last_cursor_time: Instant,
        prev_scoop_down: bool,
        prev_mouse_window: HWND,
        last_on_battery: Option<bool>,
        last_window_poll: Instant,
        tray: Win32Tray,
    }

    fn physical_backdrop_monitors(monitors: &[Win32MonitorMapping]) -> Vec<MonitorInfo> {
        // GDI `BitBlt` live backdrop capture operates in physical desktop coordinates
        // under Per-Monitor DPI Awareness v2, so pass physical monitor origins here.
        monitors
            .iter()
            .map(|m| MonitorInfo {
                x: m.phys_bounds[0],
                y: m.phys_bounds[1],
                ..m.monitor.clone()
            })
            .collect()
    }

    unsafe fn create_overlay_window(
        hinstance: HINSTANCE,
        mapping: &Win32MonitorMapping,
        show_in_screenshots: bool,
    ) -> Result<Win32OverlayWindow, PlatformError> {
        let [left, top, right, bottom] = mapping.phys_bounds;
        let phys_w = (right - left).max(1);
        let phys_h = (bottom - top).max(1);
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(overlay_ex_style_flags()),
                OVERLAY_CLASS_NAME,
                w!("desktopeffects-overlay"),
                WS_POPUP,
                left,
                top,
                phys_w,
                phys_h,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(|err| PlatformError::InitFailed(format!("CreateWindowExW: {err}")))?;

        let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) };
        let affinity_ok = unsafe { apply_display_affinity(hwnd, show_in_screenshots) };
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };

        Ok(Win32OverlayWindow {
            monitor: mapping.monitor.clone(),
            hwnd,
            excluded_from_capture: !show_in_screenshots && affinity_ok,
        })
    }

    impl WindowsOverlayBackend {
        pub fn connect(initial_preset: PresetKind, language: Language) -> Result<Self, PlatformError> {
            unsafe {
                enable_per_monitor_dpi_awareness();
                let _ = super::toast::ensure_toast_aumid();

                let hinstance = GetModuleHandleW(None)
                    .map_err(|e| PlatformError::InitFailed(format!("GetModuleHandleW: {e}")))?;

                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(overlay_wnd_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: OVERLAY_CLASS_NAME,
                    ..Default::default()
                };
                RegisterClassExW(&wc);

                let session = SessionWindow::create(hinstance.into())?;
                let monitors = enumerate_monitors();
                let mut windows: HashMap<u64, Win32OverlayWindow> =
                    HashMap::with_capacity(monitors.len());
                let show_in_screenshots = false;

                for mapping in &monitors {
                    match create_overlay_window(hinstance.into(), mapping, show_in_screenshots) {
                        Ok(win) => {
                            windows.insert(mapping.monitor.id, win);
                        }
                        Err(err) => {
                            for (_, win) in windows.drain() {
                                let _ = DestroyWindow(win.hwnd);
                            }
                            return Err(err);
                        }
                    }
                }

                let all_excluded =
                    !windows.is_empty() && windows.values().all(|w| w.excluded_from_capture);
                let backdrop_monitors = physical_backdrop_monitors(&monitors);

                let current_pid = GetCurrentProcessId();
                let current_exe_name = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));

                let tray = Win32Tray::new(initial_preset, language);
                let backdrop = WindowsBackdropManager::start(backdrop_monitors, all_excluded);

                Ok(Self {
                    hinstance: hinstance.0 as isize,
                    monitors,
                    windows,
                    pending_destroy: HashMap::new(),
                    session,
                    pending_display_reconcile: None,
                    show_in_screenshots,
                    backdrop,
                    current_pid,
                    current_exe_name,
                    pid_exe_cache: HashMap::new(),
                    prev_cursor: CursorState::default(),
                    last_cursor_time: Instant::now(),
                    prev_scoop_down: false,
                    prev_mouse_window: HWND::default(),
                    last_on_battery: None,
                    last_window_poll: Instant::now(),
                    tray,
                })
            }
        }

        fn apply_all_display_affinities(&mut self) {
            let show = self.show_in_screenshots;
            for win in self.windows.values_mut() {
                let ok = unsafe { apply_display_affinity(win.hwnd, show) };
                win.excluded_from_capture = !show && ok;
            }
            self.sync_backdrop_exclusion();
        }

        fn sync_backdrop_exclusion(&mut self) {
            let all_excluded = !self.windows.is_empty()
                && self.windows.values().all(|w| w.excluded_from_capture);
            self.backdrop
                .set_exclusion_state(self.show_in_screenshots, all_excluded);
        }

        fn reconcile_monitors(&mut self, events: &mut Vec<OverlayEvent>) {
            let new_monitors = unsafe { enumerate_monitors() };
            let diff = diff_win32_monitors(&self.monitors, &new_monitors);
            let topology_changed = self.monitors != new_monitors;
            self.monitors = new_monitors;

            if !topology_changed && diff.is_empty() {
                return;
            }

            if !diff.is_empty() {
                tracing::info!(
                    removed = diff.removed.len(),
                    resized = diff.resized.len(),
                    recreated = diff.recreated.len(),
                    added = diff.added.len(),
                    "Reconciling Windows display topology change"
                );
            }

            let hinstance = HINSTANCE(self.hinstance as *mut std::ffi::c_void);

            // Retire all removed and recreated surfaces first so every old render worker stops
            // before new swapchains are created and attached.
            for id in diff
                .removed
                .iter()
                .copied()
                .chain(diff.recreated.iter().map(|m| m.monitor.id))
            {
                if let Some(old_win) = self.windows.remove(&id) {
                    if let Some(stale) = self.pending_destroy.insert(id, old_win) {
                        unsafe {
                            let _ = DestroyWindow(stale.hwnd);
                        }
                    }
                    events.push(OverlayEvent::SurfaceRemoved { monitor_id: id });
                }
            }

            for mapping in diff.resized {
                let id = mapping.monitor.id;
                if let Some(win) = self.windows.get_mut(&id) {
                    let [left, top, right, bottom] = mapping.phys_bounds;
                    let phys_w = (right - left).max(1);
                    let phys_h = (bottom - top).max(1);
                    unsafe {
                        let _ = SetWindowPos(
                            win.hwnd,
                            Some(HWND_TOPMOST),
                            left,
                            top,
                            phys_w,
                            phys_h,
                            SWP_NOACTIVATE,
                        );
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
                match unsafe { create_overlay_window(hinstance, &mapping, self.show_in_screenshots) }
                {
                    Ok(new_win) => {
                        let target = self.make_target(&new_win);
                        self.windows.insert(id, new_win);
                        events.push(OverlayEvent::SurfaceReady(target));
                    }
                    Err(err) => {
                        tracing::error!(
                            ?err,
                            monitor_id = id,
                            "Failed to create overlay window after display change"
                        );
                    }
                }
            }

            self.backdrop
                .set_monitors(physical_backdrop_monitors(&self.monitors));
            self.sync_backdrop_exclusion();
        }

        fn make_target(&self, win: &Win32OverlayWindow) -> OverlayTarget {
            let mut handle = Win32WindowHandle::new(
                NonZeroIsize::new(win.hwnd.0 as isize).expect("HWND is non-zero"),
            );
            handle.hinstance = NonZeroIsize::new(self.hinstance);
            OverlayTarget {
                monitor: win.monitor.clone(),
                display_handle: RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
                window_handle: RawWindowHandle::Win32(handle),
            }
        }
    }

    impl OverlayBackend for WindowsOverlayBackend {
        fn backend_kind(&self) -> SessionBackend {
            SessionBackend::Windows
        }

        fn overlay_targets(&self) -> Vec<OverlayTarget> {
            self.windows.values().map(|w| self.make_target(w)).collect()
        }

        fn pump_events(&mut self) -> Result<Vec<OverlayEvent>, PlatformError> {
            let mut events = Vec::new();

            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                while let Some(session_ev) = self.session.try_recv() {
                    match session_ev {
                        SessionWindowEvent::ScreenLocked(locked) => {
                            events.push(OverlayEvent::ScreenLockedChanged(locked));
                        }
                        SessionWindowEvent::SessionEnding => {
                            tracing::info!("Windows session ending; requesting graceful shutdown");
                            events.push(OverlayEvent::TrayCommand(TrayCommand::Quit));
                        }
                        SessionWindowEvent::DisplayChanged => {
                            self.pending_display_reconcile = Some(Instant::now());
                        }
                    }
                }

                if OVERLAY_DISPLAY_CHANGED.swap(false, Ordering::AcqRel) {
                    self.pending_display_reconcile = Some(Instant::now());
                }

                if let Some(since) = self.pending_display_reconcile
                    && since.elapsed() >= DISPLAY_RECONCILE_DEBOUNCE
                {
                    self.pending_display_reconcile = None;
                    self.reconcile_monitors(&mut events);
                }

                let [primary_key, secondary_key] =
                    mouse_buttons(GetSystemMetrics(SM_SWAPBUTTON) != 0);
                let primary_state = GetAsyncKeyState(i32::from(primary_key.0));
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    let now = Instant::now();
                    let dt = now.duration_since(self.last_cursor_time).as_secs_f32();
                    self.last_cursor_time = now;
                    let (lx, ly) = physical_point_to_logical(pt.x, pt.y, &self.monitors);
                    let mut next = update_cursor_velocity(self.prev_cursor, lx, ly, dt);
                    next.left_down = primary_state < 0;
                    let window = GetAncestor(WindowFromPoint(pt), GA_ROOT);
                    if pressed(
                        primary_state,
                        self.prev_cursor.left_down,
                        window == self.prev_mouse_window,
                    ) && !is_settings_window(
                        window,
                        self.current_exe_name.as_deref(),
                        &mut self.pid_exe_cache,
                    ) {
                        events.push(OverlayEvent::LeftClick {
                            x: next.x,
                            y: next.y,
                        });
                    }
                    self.prev_mouse_window = window;
                    self.prev_cursor = next;
                    events.push(OverlayEvent::CursorUpdated(next));
                }

                let secondary = GetAsyncKeyState(i32::from(secondary_key.0));
                let shift = GetAsyncKeyState(i32::from(VK_SHIFT.0));
                let scoop_down = secondary < 0 || shift < 0;
                if scoop_down != self.prev_scoop_down {
                    events.push(if scoop_down {
                        OverlayEvent::PickupSnowball
                    } else {
                        OverlayEvent::ReleaseSnowball
                    });
                }
                self.prev_scoop_down = scoop_down;

                let mut power = SYSTEM_POWER_STATUS::default();
                if GetSystemPowerStatus(&mut power).is_ok() {
                    let on_battery = ac_line_status_to_on_battery(power.ACLineStatus);
                    if self.last_on_battery != Some(on_battery) {
                        self.last_on_battery = Some(on_battery);
                        events.push(OverlayEvent::BatteryChanged(on_battery));
                    }
                }
            }

            if self.last_window_poll.elapsed().as_millis() >= 33 {
                self.last_window_poll = Instant::now();
                events.push(OverlayEvent::WindowsUpdated(enumerate_windows(
                    &self.monitors,
                    self.current_pid,
                    &mut self.pid_exe_cache,
                )));
            }

            self.tray.drain_events(&mut events);

            self.backdrop.drain_events(&mut events);
            Ok(events)
        }

        fn sync_tray_state(&self, paused: bool, preset: PresetKind) {
            self.backdrop.set_paused(paused);
            self.tray.sync_state(paused, preset);
        }

        fn sync_tray_scene(&self, scene: &SceneConfig) {
            self.tray.sync_scene(scene);
        }

        fn sync_tray_language(&mut self, language: Language) {
            self.tray.set_language(language);
        }

        fn sync_tray_effects(&self, garland: bool, sound: bool) {
            self.tray.sync_effects(garland, sound);
        }

        fn set_show_in_screenshots(&mut self, show: bool) {
            self.show_in_screenshots = show;
            self.apply_all_display_affinities();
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
                unsafe {
                    let _ = DestroyWindow(win.hwnd);
                }
            }
        }
    }

    impl Drop for WindowsOverlayBackend {
        fn drop(&mut self) {
            for (_, win) in self.windows.drain().chain(self.pending_destroy.drain()) {
                unsafe {
                    let _ = DestroyWindow(win.hwnd);
                }
            }
        }
    }

    unsafe fn enable_per_monitor_dpi_awareness() {
        // Prefer Per-Monitor v2 (Windows 10 1703+); fall back to Per-Monitor v1 on older builds.
        // Errors such as ERROR_ACCESS_DENIED mean awareness was already configured (e.g. manifest).
        if unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
            .is_err()
        {
            let _ = unsafe { SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE) };
        }
    }

    unsafe fn apply_display_affinity(hwnd: HWND, show_in_screenshots: bool) -> bool {
        let affinity =
            WINDOW_DISPLAY_AFFINITY(display_affinity_for_screenshots(show_in_screenshots));
        if let Err(err) = unsafe { SetWindowDisplayAffinity(hwnd, affinity) } {
            tracing::warn!(
                ?err,
                show_in_screenshots,
                "SetWindowDisplayAffinity failed on overlay window"
            );
            false
        } else {
            true
        }
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if matches!(msg, WM_DISPLAYCHANGE | WM_DPICHANGED) {
            OVERLAY_DISPLAY_CHANGED.store(true, Ordering::Release);
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn mouse_buttons(swapped: bool) -> [VIRTUAL_KEY; 2] {
        if swapped {
            [VK_RBUTTON, VK_LBUTTON]
        } else {
            [VK_LBUTTON, VK_RBUTTON]
        }
    }

    fn pressed(state: i16, prev_down: bool, same_window: bool) -> bool {
        !prev_down && (state < 0 || (same_window && state & 1 != 0))
    }

    #[cfg(test)]
    #[test]
    fn mouse_button_mapping_and_press_edges() {
        assert_eq!(mouse_buttons(false), [VK_LBUTTON, VK_RBUTTON]);
        assert_eq!(mouse_buttons(true), [VK_RBUTTON, VK_LBUTTON]);
        assert!(pressed(i16::MIN, false, false));
        assert!(!pressed(i16::MIN, true, true));
        assert!(pressed(1, false, true));
        assert!(!pressed(1, false, false));
    }
}

#[cfg(target_os = "windows")]
pub use win32_impl::{WindowsOverlayBackend, attach_parent_console_if_needed};
#[cfg(target_os = "windows")]
pub(crate) use toast::ensure_toast_aumid;
#[cfg(target_os = "windows")]
pub(crate) use win32_impl::open_url_win32;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_flags_power_and_affinity_work() {
        assert_ne!(overlay_ex_style_flags(), 0);
        assert!(ac_line_status_to_on_battery(0));
        assert!(!ac_line_status_to_on_battery(1));
        assert_eq!(
            display_affinity_for_screenshots(false),
            WIN32_DISPLAY_AFFINITY_EXCLUDE_FROM_CAPTURE
        );
        assert_eq!(
            display_affinity_for_screenshots(true),
            WIN32_DISPLAY_AFFINITY_NONE
        );
        assert!(is_allowed_external_url("https://github.com/MKultra6969/desktopeffects"));
        assert!(is_allowed_external_url("HTTP://example.com"));
        assert!(!is_allowed_external_url("file:///C:/Windows/system32/cmd.exe"));
        assert!(!is_allowed_external_url("calc.exe"));
        assert!(!is_allowed_external_url("https://"));
    }
}
