//! Win32 top-level window tracking, fullscreen/maximized detection, and process executable lookup.

use de_core::types::WindowRect;

const WS_EX_TRANSPARENT_BIT: u32 = 0x0000_0020;
const WS_EX_TOOLWINDOW_BIT: u32 = 0x0000_0080;
const WS_EX_APPWINDOW_BIT: u32 = 0x0004_0000;
const WS_EX_LAYERED_BIT: u32 = 0x0008_0000;
const WS_CAPTION_BITS: u32 = 0x00C0_0000;
const WS_THICKFRAME_BIT: u32 = 0x0004_0000;

/// Checks whether a Win32 window class name represents the desktop shell or taskbar.
pub fn is_win32_shell_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// Returns whether a visible, non-cloaked Win32 window should be tracked as a snow ledge/occluder.
///
/// Always keeps desktop/taskbar shell windows, while filtering out auxiliary tool windows
/// (`WS_EX_TOOLWINDOW` without `WS_EX_APPWINDOW`) and third-party click-through layered overlays.
pub const fn should_track_win32_window(ex_style: u32, is_desktop_or_panel: bool) -> bool {
    if is_desktop_or_panel {
        return true;
    }
    let is_app_window = (ex_style & WS_EX_APPWINDOW_BIT) != 0;
    let is_tool_window = (ex_style & WS_EX_TOOLWINDOW_BIT) != 0;
    if is_tool_window && !is_app_window {
        return false;
    }
    let is_clickthrough_overlay =
        (ex_style & WS_EX_TRANSPARENT_BIT) != 0 && (ex_style & WS_EX_LAYERED_BIT) != 0;
    if is_clickthrough_overlay && !is_app_window {
        return false;
    }
    true
}

/// Determines whether a Win32 window is truly fullscreen on its monitor.
///
/// Distinguishes exclusive/borderless fullscreen apps and fullscreen browser video from
/// regular maximized windows, including when the Windows taskbar is set to auto-hide.
pub fn is_win32_fullscreen(
    win_bounds: [i32; 4],
    monitor_bounds: [i32; 4],
    work_bounds: [i32; 4],
    style: u32,
    is_maximized: bool,
    is_minimized: bool,
    is_desktop_or_panel: bool,
) -> bool {
    if is_minimized || is_desktop_or_panel {
        return false;
    }
    if monitor_bounds[2] <= monitor_bounds[0] || monitor_bounds[3] <= monitor_bounds[1] {
        return false;
    }

    let covers_monitor = win_bounds[0] <= monitor_bounds[0]
        && win_bounds[1] <= monitor_bounds[1]
        && win_bounds[2] >= monitor_bounds[2]
        && win_bounds[3] >= monitor_bounds[3];
    if !covers_monitor {
        return false;
    }

    let taskbar_reserves_space = work_bounds[0] > monitor_bounds[0]
        || work_bounds[1] > monitor_bounds[1]
        || work_bounds[2] < monitor_bounds[2]
        || work_bounds[3] < monitor_bounds[3];
    if taskbar_reserves_space {
        return true;
    }

    // No reserved taskbar strip (auto-hide taskbar or secondary monitor without taskbar):
    // a regular maximized window still carries a standard caption or sizing frame.
    let has_standard_frame = (style & WS_CAPTION_BITS) == WS_CAPTION_BITS
        || (style & WS_THICKFRAME_BIT) != 0;
    !is_maximized || !has_standard_frame
}

/// Extracts the executable file name (e.g. `"chrome.exe"`) from a full Win32 image path.
pub fn extract_exe_name(full_path: &str) -> Option<String> {
    let name = full_path
        .rsplit(['\\', '/'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(name.to_string())
}

/// Reorders top-to-bottom `EnumWindows` results into bottom-to-top `z_order` (`0` = bottommost).
pub fn assign_bottom_up_z_order(windows: &mut [WindowRect]) {
    let len = windows.len();
    for (idx, win) in windows.iter_mut().enumerate() {
        win.z_order = (len - 1 - idx) as u32;
    }
}

#[cfg(target_os = "windows")]
pub(super) mod win32 {
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;

    use de_core::policy::is_own_overlay_class;
    use de_core::types::WindowRect;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetWindowLongW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed,
    };
    use windows::core::{BOOL, PWSTR};

    use super::{
        assign_bottom_up_z_order, extract_exe_name, is_win32_fullscreen, is_win32_shell_class,
        should_track_win32_window,
    };
    use crate::windows::monitors::{
        Win32MonitorMapping, monitor_bounds_for_window, physical_rect_to_logical,
    };

    pub(crate) unsafe fn is_settings_window(
        window: HWND,
        current_exe_name: Option<&str>,
        pid_exe_cache: &mut HashMap<u32, Option<String>>,
    ) -> bool {
        if window.0.is_null() {
            return false;
        }
        let mut title = [0u16; 128];
        let len = unsafe { GetWindowTextW(window, &mut title) } as usize;
        if String::from_utf16_lossy(&title[..len]) == "DesktopEffects — Settings" {
            return true;
        }
        if let Some(expected_exe) = current_exe_name {
            let mut pid = 0u32;
            let _ = unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
            if pid != 0
                && let Some(exe) = cached_process_exe_name(pid, pid_exe_cache)
                && exe.eq_ignore_ascii_case(expected_exe)
            {
                return true;
            }
        }
        false
    }

    fn cached_process_exe_name(
        pid: u32,
        cache: &mut HashMap<u32, Option<String>>,
    ) -> Option<String> {
        cache
            .entry(pid)
            .or_insert_with(|| unsafe { query_process_exe_name(pid) })
            .clone()
    }

    unsafe fn query_process_exe_name(pid: u32) -> Option<String> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
        }
        .is_ok();
        let _ = unsafe { CloseHandle(handle) };
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        extract_exe_name(&path)
    }

    struct EnumWindowsContext<'a> {
        monitors: &'a [Win32MonitorMapping],
        current_pid: u32,
        pid_exe_cache: &'a mut HashMap<u32, Option<String>>,
        seen_pids: HashSet<u32>,
        list: Vec<WindowRect>,
    }

    pub(crate) fn enumerate_windows(
        monitors: &[Win32MonitorMapping],
        current_pid: u32,
        pid_exe_cache: &mut HashMap<u32, Option<String>>,
    ) -> Vec<WindowRect> {
        let mut ctx = EnumWindowsContext {
            monitors,
            current_pid,
            pid_exe_cache,
            seen_pids: HashSet::new(),
            list: Vec::new(),
        };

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

            let ctx = unsafe { &mut *(lparam.0 as *mut EnumWindowsContext<'_>) };

            let mut pid = 0u32;
            let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != 0 && pid == ctx.current_pid {
                return BOOL(1);
            }

            let mut buf = [0u16; 256];
            let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
            let win_class = String::from_utf16_lossy(&buf[..len]);
            if win_class == "DesktopEffectsOverlayClass"
                || win_class == "DesktopEffectsSessionClass"
                || is_own_overlay_class(&win_class)
            {
                return BOOL(1);
            }

            let is_desktop_or_panel = is_win32_shell_class(&win_class);
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if !should_track_win32_window(ex_style, is_desktop_or_panel) {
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

            let phys_bounds = [rect.left, rect.top, rect.right, rect.bottom];
            if phys_bounds[2] <= phys_bounds[0] || phys_bounds[3] <= phys_bounds[1] {
                return BOOL(1);
            }

            let (x, y, width, height) = physical_rect_to_logical(phys_bounds, ctx.monitors);
            if width == 0 || height == 0 {
                return BOOL(1);
            }

            let is_minimized = unsafe { IsIconic(hwnd) }.as_bool();
            let is_maximized = !is_minimized && unsafe { IsZoomed(hwnd) }.as_bool();
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;

            let is_fullscreen = if let Some((mon_bounds, work_bounds)) =
                unsafe { monitor_bounds_for_window(hwnd, ctx.monitors) }
            {
                is_win32_fullscreen(
                    phys_bounds,
                    mon_bounds,
                    work_bounds,
                    style,
                    is_maximized,
                    is_minimized,
                    is_desktop_or_panel,
                )
            } else {
                false
            };

            let app_class = if is_desktop_or_panel || pid == 0 {
                win_class
            } else {
                ctx.seen_pids.insert(pid);
                cached_process_exe_name(pid, ctx.pid_exe_cache).unwrap_or(win_class)
            };

            ctx.list.push(WindowRect {
                id: hwnd.0 as u64,
                x,
                y,
                width,
                height,
                z_order: 0,
                is_minimized,
                is_fullscreen,
                is_desktop_or_panel,
                is_maximized,
                is_on_other_desktop: false,
                app_class,
            });
            BOOL(1)
        }

        unsafe {
            let _ = EnumWindows(Some(callback), LPARAM(&mut ctx as *mut _ as isize));
        }
        ctx.pid_exe_cache
            .retain(|pid, _| ctx.seen_pids.contains(pid));
        assign_bottom_up_z_order(&mut ctx.list);
        ctx.list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_class_and_z_order_work() {
        assert!(is_win32_shell_class("Shell_TrayWnd"));
        assert!(!is_win32_shell_class("notepad.exe"));

        let mut wins = vec![
            WindowRect {
                id: 1,
                width: 100,
                height: 100,
                app_class: "top".into(),
                ..Default::default()
            },
            WindowRect {
                id: 2,
                width: 100,
                height: 100,
                app_class: "bottom".into(),
                ..Default::default()
            },
        ];
        assign_bottom_up_z_order(&mut wins);
        assert_eq!(wins[0].z_order, 1);
        assert_eq!(wins[1].z_order, 0);
    }

    #[test]
    fn window_tracking_filter_skips_toolwindows_and_overlays_but_keeps_shell() {
        assert!(should_track_win32_window(0, false));
        assert!(!should_track_win32_window(WS_EX_TOOLWINDOW_BIT, false));
        assert!(should_track_win32_window(
            WS_EX_TOOLWINDOW_BIT | WS_EX_APPWINDOW_BIT,
            false
        ));
        assert!(should_track_win32_window(WS_EX_TOOLWINDOW_BIT, true));
        assert!(!should_track_win32_window(
            WS_EX_TRANSPARENT_BIT | WS_EX_LAYERED_BIT,
            false
        ));
        assert!(should_track_win32_window(
            WS_EX_TRANSPARENT_BIT | WS_EX_LAYERED_BIT | WS_EX_APPWINDOW_BIT,
            false
        ));
    }

    #[test]
    fn fullscreen_detection_handles_taskbar_and_autohide() {
        let mon = [0, 0, 1920, 1080];
        let work_with_taskbar = [0, 0, 1920, 1040];
        let normal_style = WS_CAPTION_BITS | WS_THICKFRAME_BIT;

        assert!(!is_win32_fullscreen(
            work_with_taskbar,
            mon,
            work_with_taskbar,
            normal_style,
            true,
            false,
            false,
        ));
        assert!(is_win32_fullscreen(
            mon,
            mon,
            work_with_taskbar,
            normal_style,
            false,
            false,
            false,
        ));
        assert!(!is_win32_fullscreen(
            mon,
            mon,
            mon,
            normal_style,
            true,
            false,
            false,
        ));
        assert!(is_win32_fullscreen(mon, mon, mon, 0, true, false, false));
        assert!(is_win32_fullscreen(
            mon,
            mon,
            mon,
            normal_style,
            false,
            false,
            false,
        ));
        assert!(!is_win32_fullscreen(
            mon,
            mon,
            work_with_taskbar,
            0,
            false,
            false,
            true,
        ));
        assert!(!is_win32_fullscreen(
            mon,
            mon,
            work_with_taskbar,
            0,
            false,
            true,
            false,
        ));
    }

    #[test]
    fn exe_name_extraction_handles_windows_paths() {
        assert_eq!(
            extract_exe_name(r"C:\Program Files\Google\Chrome\Application\chrome.exe").as_deref(),
            Some("chrome.exe")
        );
        assert_eq!(extract_exe_name("/usr/bin/vlc").as_deref(), Some("vlc"));
        assert_eq!(extract_exe_name("   "), None);
    }
}
