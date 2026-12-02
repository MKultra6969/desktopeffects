//! Windows platform backend (click-through DirectComposition windows,
//! `EnumWindows` + `DWMWA_EXTENDED_FRAME_BOUNDS`, `GetCursorPos`, `GetSystemPowerStatus`, `tray-icon`).

#[cfg(target_os = "windows")]
pub mod autostart;

use de_core::types::{MonitorInfo, WindowRect};

/// Computes Win32 extended window style flags for a topmost, click-through, toolwindow overlay.
pub const fn overlay_ex_style_flags() -> u32 {
    // WS_EX_TOPMOST (0x8) | WS_EX_TRANSPARENT (0x20) | WS_EX_TOOLWINDOW (0x80)
    // | WS_EX_LAYERED (0x80000) | WS_EX_NOREDIRECTIONBITMAP (0x200000) | WS_EX_NOACTIVATE (0x08000000)
    0x0000_0008 | 0x0000_0020 | 0x0000_0080 | 0x0008_0000 | 0x0020_0000 | 0x0800_0000
}

/// Converts Win32 `SYSTEM_POWER_STATUS::ACLineStatus` (`0` = offline/battery, `1` = online/AC, `255` = unknown)
/// into `on_battery` boolean.
pub const fn ac_line_status_to_on_battery(ac_line_status: u8) -> bool {
    ac_line_status == 0
}

/// Normalizes a Win32 RECT `(left, top, right, bottom)` into `(x, y, width, height)`.
pub fn normalize_win32_rect(left: i32, top: i32, right: i32, bottom: i32) -> (i32, i32, u32, u32) {
    let w = (right - left).max(0) as u32;
    let h = (bottom - top).max(0) as u32;
    (left, top, w, h)
}

/// Checks whether a Win32 window class name represents the desktop shell or taskbar.
pub fn is_win32_shell_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// Builds a `MonitorInfo` from Win32 monitor bounds `[left, top, right, bottom]`.
pub fn monitor_from_win32_bounds(
    id: u64,
    name: String,
    bounds: [i32; 4],
    dpi: u32,
    refresh_hz: f32,
) -> MonitorInfo {
    let (x, y, width, height) = normalize_win32_rect(bounds[0], bounds[1], bounds[2], bounds[3]);
    MonitorInfo {
        id,
        name,
        x,
        y,
        width,
        height,
        scale_factor: (dpi.max(96) as f32) / 96.0,
        refresh_hz: if refresh_hz >= 1.0 { refresh_hz } else { 60.0 },
    }
}

/// Reorders top-to-bottom `EnumWindows` results into bottom-to-top `z_order` (`0` = bottommost).
pub fn assign_bottom_up_z_order(windows: &mut [WindowRect]) {
    let len = windows.len();
    for (idx, win) in windows.iter_mut().enumerate() {
        win.z_order = (len - 1 - idx) as u32;
    }
}

#[cfg(target_os = "windows")]
mod win32_impl {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::num::NonZeroIsize;
    use std::time::Instant;

    use de_core::policy::{is_own_overlay_class, update_cursor_velocity};
    use de_core::presets::PresetKind;
    use de_core::types::{CursorState, Language, MonitorInfo, SessionBackend, WindowRect};
    use raw_window_handle::{
        RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
    };
    use tray_icon::TrayIconBuilder;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, HDC,
        HMONITOR, MONITORINFOEXW, GetMonitorInfoW,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_RBUTTON, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows,
        GetClassNameW, GetCursorPos, IsIconic, IsWindowVisible, LWA_ALPHA, MSG, PM_REMOVE,
        PeekMessageW, RegisterClassExW, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes,
        ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WNDCLASSEXW, WS_POPUP,
    };
    use windows::core::{BOOL, PCWSTR, w};

    use super::{
        ac_line_status_to_on_battery, assign_bottom_up_z_order, is_win32_shell_class,
        monitor_from_win32_bounds, normalize_win32_rect, overlay_ex_style_flags,
    };
    use crate::{OverlayBackend, OverlayEvent, OverlayTarget, PlatformError, TrayCommand};

    struct Win32OverlayWindow {
        monitor: MonitorInfo,
        hwnd: HWND,
    }

    pub struct WindowsOverlayBackend {
        hinstance: isize,
        windows: HashMap<u64, Win32OverlayWindow>,
        pending_destroy: HashMap<u64, Win32OverlayWindow>,
        prev_cursor: CursorState,
        last_cursor_time: Instant,
        prev_secondary: bool,
        prev_shift: bool,
        last_on_battery: Option<bool>,
        last_window_poll: Instant,
        tray_icon: Option<tray_icon::TrayIcon>,
        tray_ids: HashMap<String, TrayCommand>,
        language: Language,
    }

    impl WindowsOverlayBackend {
        pub fn connect(language: Language) -> Result<Self, PlatformError> {
            unsafe {
                let hinstance = GetModuleHandleW(None)
                    .map_err(|e| PlatformError::InitFailed(format!("GetModuleHandleW: {e}")))?;

                let class_name = w!("DesktopEffectsOverlayClass");
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(overlay_wnd_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassExW(&wc);

                let monitors = enumerate_monitors();
                let mut windows = HashMap::with_capacity(monitors.len());

                for mon in monitors {
                    let hwnd = CreateWindowExW(
                        WINDOW_EX_STYLE(overlay_ex_style_flags()),
                        class_name,
                        w!("desktopeffects-overlay"),
                        WS_POPUP,
                        mon.x,
                        mon.y,
                        mon.width as i32,
                        mon.height as i32,
                        None,
                        None,
                        Some(hinstance.into()),
                        None,
                    )
                    .map_err(|e| PlatformError::InitFailed(format!("CreateWindowExW: {e}")))?;

                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

                    windows.insert(mon.id, Win32OverlayWindow { monitor: mon, hwnd });
                }

                let (tray_icon, tray_ids) = create_win32_tray(language);

                Ok(Self {
                    hinstance: hinstance.0 as isize,
                    windows,
                    pending_destroy: HashMap::new(),
                    prev_cursor: CursorState::default(),
                    last_cursor_time: Instant::now(),
                    prev_secondary: false,
                    prev_shift: false,
                    last_on_battery: None,
                    last_window_poll: Instant::now(),
                    tray_icon,
                    tray_ids,
                    language,
                })
            }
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

                // Cursor tracking
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    let now = Instant::now();
                    let dt = now.duration_since(self.last_cursor_time).as_secs_f32();
                    self.last_cursor_time = now;
                    let next =
                        update_cursor_velocity(self.prev_cursor, pt.x as f32, pt.y as f32, dt);
                    self.prev_cursor = next;
                    events.push(OverlayEvent::CursorUpdated(next));
                }

                // Explicit snowball scoop: right mouse button or Shift.
                let secondary_state = GetAsyncKeyState(VK_RBUTTON.0 as i32);
                let shift_state = GetAsyncKeyState(VK_SHIFT.0 as i32);
                let secondary = secondary_state < 0 || (secondary_state & 1) != 0;
                let shift = shift_state < 0 || (shift_state & 1) != 0;
                if (secondary && !self.prev_secondary) || (shift && !self.prev_shift) {
                    events.push(OverlayEvent::PickupSnowball);
                }
                self.prev_secondary = secondary;
                self.prev_shift = shift;

                // Power status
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
                events.push(OverlayEvent::WindowsUpdated(enumerate_windows()));
            }

            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if let Some(&cmd) = self.tray_ids.get(ev.id.0.as_str()) {
                    events.push(OverlayEvent::TrayCommand(cmd));
                }
            }

            Ok(events)
        }

        fn sync_tray_language(&mut self, language: Language) {
            if self.language == language {
                return;
            }
            self.language = language;
            let (tray_icon, tray_ids) = create_win32_tray(language);
            self.tray_icon = tray_icon;
            self.tray_ids = tray_ids;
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

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn create_win32_tray(
        language: Language,
    ) -> (Option<tray_icon::TrayIcon>, HashMap<String, TrayCommand>) {
        let mut map = HashMap::new();
        let menu = Menu::new();
        let pause_item = MenuItem::new(
            language.t("Pause / Resume", "Пауза / Возобновить"),
            true,
            None,
        );
        map.insert(pause_item.id().0.clone(), TrayCommand::TogglePaused);
        let _ = menu.append(&pause_item);

        let presets_menu = Submenu::new(
            language.t("Graphics preset", "Пресет графики"),
            true,
        );
        for &p in &PresetKind::BUILTINS {
            let item = MenuItem::new(p.label(), true, None);
            map.insert(item.id().0.clone(), TrayCommand::SelectPreset(p));
            let _ = presets_menu.append(&item);
        }
        let _ = menu.append(&presets_menu);

        let settings_item = MenuItem::new(language.t("Settings...", "Настройки..."), true, None);
        map.insert(settings_item.id().0.clone(), TrayCommand::OpenSettings);
        let _ = menu.append(&settings_item);
        let _ = menu.append(&PredefinedMenuItem::separator());

        let reload_item = MenuItem::new(
            language.t("Reload config", "Перезагрузить конфиг"),
            true,
            None,
        );
        map.insert(reload_item.id().0.clone(), TrayCommand::ReloadConfig);
        let _ = menu.append(&reload_item);

        let quit_item = MenuItem::new(language.t("Quit", "Выход"), true, None);
        map.insert(quit_item.id().0.clone(), TrayCommand::Quit);
        let _ = menu.append(&quit_item);

        let tray = TrayIconBuilder::new()
            .with_tooltip("DesktopEffects")
            .with_menu(Box::new(menu))
            .build()
            .ok();

        (tray, map)
    }

    unsafe fn enumerate_monitors() -> Vec<MonitorInfo> {
        let mut list: Vec<MonitorInfo> = Vec::new();
        unsafe extern "system" fn callback(
            hmon: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            let out = unsafe { &mut *(lparam.0 as *mut Vec<MonitorInfo>) };
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if unsafe { GetMonitorInfoW(hmon, &mut info.monitorInfo) }.as_bool() {
                let mut dpi_x = 96u32;
                let mut dpi_y = 96u32;
                let _ = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };

                let mut dev = DEVMODEW {
                    dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                    ..Default::default()
                };
                let refresh_hz = if unsafe {
                    EnumDisplaySettingsW(
                        PCWSTR(info.szDevice.as_ptr()),
                        ENUM_CURRENT_SETTINGS,
                        &mut dev,
                    )
                }
                .as_bool()
                {
                    dev.dmDisplayFrequency as f32
                } else {
                    60.0
                };

                let name_len = info
                    .szDevice
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.szDevice.len());
                let name = String::from_utf16_lossy(&info.szDevice[..name_len]);
                let rc = info.monitorInfo.rcMonitor;
                out.push(monitor_from_win32_bounds(
                    hmon.0 as u64,
                    name,
                    [rc.left, rc.top, rc.right, rc.bottom],
                    dpi_x,
                    refresh_hz,
                ));
            }
            BOOL(1)
        }

        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(callback),
                LPARAM(&mut list as *mut _ as isize),
            );
        }
        list
    }

    fn enumerate_windows() -> Vec<WindowRect> {
        let mut list: Vec<WindowRect> = Vec::new();
        unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                return BOOL(1);
            }
            let mut cloaked: u32 = 0;
            let _ = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED,
                    &mut cloaked as *mut u32 as *mut c_void,
                    std::mem::size_of::<u32>() as u32,
                )
            };
            if cloaked != 0 {
                return BOOL(1);
            }

            let mut buf = [0u16; 256];
            let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
            let app_class = String::from_utf16_lossy(&buf[..len]);
            if app_class == "DesktopEffectsOverlayClass" || is_own_overlay_class(&app_class) {
                return BOOL(1);
            }

            let mut rect = RECT::default();
            let got_dwm = unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    &mut rect as *mut RECT as *mut c_void,
                    std::mem::size_of::<RECT>() as u32,
                )
            }
            .is_ok();
            if !got_dwm {
                return BOOL(1);
            }

            let (x, y, width, height) =
                normalize_win32_rect(rect.left, rect.top, rect.right, rect.bottom);
            if width == 0 || height == 0 {
                return BOOL(1);
            }

            let is_minimized = unsafe { IsIconic(hwnd) }.as_bool();
            let is_desktop_or_panel = is_win32_shell_class(&app_class);
            let out = unsafe { &mut *(lparam.0 as *mut Vec<WindowRect>) };
            out.push(WindowRect {
                id: hwnd.0 as u64,
                x,
                y,
                width,
                height,
                z_order: 0,
                is_minimized,
                is_fullscreen: false,
                is_desktop_or_panel,
                app_class,
                ..Default::default()
            });
            BOOL(1)
        }

        unsafe {
            let _ = EnumWindows(Some(callback), LPARAM(&mut list as *mut _ as isize));
        }
        assign_bottom_up_z_order(&mut list);
        list
    }
}

#[cfg(target_os = "windows")]
pub use win32_impl::WindowsOverlayBackend;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_helpers_and_z_order_work() {
        assert_ne!(overlay_ex_style_flags(), 0);
        assert!(ac_line_status_to_on_battery(0));
        assert!(!ac_line_status_to_on_battery(1));
        assert!(is_win32_shell_class("Shell_TrayWnd"));
        assert!(!is_win32_shell_class("notepad.exe"));

        let mon = monitor_from_win32_bounds(
            1,
            "\\\\.\\DISPLAY1".into(),
            [0, 0, 2560, 1440],
            144,
            144.0,
        );
        assert_eq!(mon.width, 2560);
        assert!((mon.scale_factor - 1.5).abs() < 1e-4);

        let mut wins = vec![
            WindowRect {
                id: 1,
                x: 0,
                y: 0,
                width: 100,
                height: 100,
                z_order: 0,
                is_minimized: false,
                is_fullscreen: false,
                is_desktop_or_panel: false,
                app_class: "top".into(),
                ..Default::default()
            },
            WindowRect {
                id: 2,
                x: 0,
                y: 0,
                width: 100,
                height: 100,
                z_order: 0,
                is_minimized: false,
                is_fullscreen: false,
                is_desktop_or_panel: false,
                app_class: "bottom".into(),
                ..Default::default()
            },
        ];
        assign_bottom_up_z_order(&mut wins);
        assert_eq!(wins[0].z_order, 1);
        assert_eq!(wins[1].z_order, 0);
    }
}
