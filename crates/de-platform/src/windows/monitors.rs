//! Win32 monitor enumeration, Per-Monitor DPI layout projection, and physical-to-logical mapping.

use de_core::types::MonitorInfo;

/// Raw physical Win32 monitor descriptor before projecting into logical desktop space.
#[derive(Debug, Clone, PartialEq)]
pub struct Win32MonitorSpec {
    pub id: u64,
    pub name: String,
    /// Physical desktop bounds `[left, top, right, bottom]` in pixels.
    pub phys_bounds: [i32; 4],
    /// Physical work-area bounds `[left, top, right, bottom]` (excluding taskbar).
    pub work_bounds: [i32; 4],
    pub dpi: u32,
    pub refresh_hz: f32,
}

/// Paired physical Win32 bounds and logical `MonitorInfo` used to map
/// physical Win32 window/cursor coordinates into global logical desktop space.
#[derive(Debug, Clone, PartialEq)]
pub struct Win32MonitorMapping {
    pub phys_bounds: [i32; 4],
    pub work_bounds: [i32; 4],
    pub monitor: MonitorInfo,
}

/// Topology changes between two enumerated Win32 monitor layouts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonitorLayoutDiff {
    /// Monitor IDs removed from the active display topology.
    pub removed: Vec<u64>,
    /// Monitors whose physical/logical origin, DPI, refresh rate, and name stayed the same
    /// and only physical width/height changed (can be resized in place).
    pub resized: Vec<Win32MonitorMapping>,
    /// Monitors whose ID persisted, but origin, DPI scale, refresh rate, or device name changed
    /// (require recreating the overlay window & render worker so `MonitorInfo` updates cleanly).
    pub recreated: Vec<Win32MonitorMapping>,
    /// Newly connected monitors.
    pub added: Vec<Win32MonitorMapping>,
}

impl MonitorLayoutDiff {
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty()
            && self.resized.is_empty()
            && self.recreated.is_empty()
            && self.added.is_empty()
    }
}

/// Computes the surface lifecycle operations needed to transition from `old` to `new` monitors.
pub fn diff_win32_monitors(
    old: &[Win32MonitorMapping],
    new: &[Win32MonitorMapping],
) -> MonitorLayoutDiff {
    let mut diff = MonitorLayoutDiff::default();

    for old_m in old {
        if !new.iter().any(|n| n.monitor.id == old_m.monitor.id) {
            diff.removed.push(old_m.monitor.id);
        }
    }

    for new_m in new {
        match old.iter().find(|o| o.monitor.id == new_m.monitor.id) {
            None => diff.added.push(new_m.clone()),
            Some(old_m) => {
                let same_phys_origin = old_m.phys_bounds[0] == new_m.phys_bounds[0]
                    && old_m.phys_bounds[1] == new_m.phys_bounds[1];
                let same_size = old_m.monitor.width == new_m.monitor.width
                    && old_m.monitor.height == new_m.monitor.height;
                let same_logical_origin =
                    old_m.monitor.x == new_m.monitor.x && old_m.monitor.y == new_m.monitor.y;
                let same_scale =
                    (old_m.monitor.scale_factor - new_m.monitor.scale_factor).abs() < 1e-4;
                let same_refresh =
                    (old_m.monitor.refresh_hz - new_m.monitor.refresh_hz).abs() < 0.25;
                let same_name = old_m.monitor.name == new_m.monitor.name;

                if same_phys_origin
                    && same_size
                    && same_logical_origin
                    && same_scale
                    && same_refresh
                    && same_name
                {
                    continue;
                }

                if same_phys_origin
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

/// Normalizes a Win32 RECT `(left, top, right, bottom)` into `(x, y, width, height)`.
pub fn normalize_win32_rect(left: i32, top: i32, right: i32, bottom: i32) -> (i32, i32, u32, u32) {
    let w = (right - left).max(0) as u32;
    let h = (bottom - top).max(0) as u32;
    (left, top, w, h)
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

/// Projects physical Per-Monitor-DPI-aware Win32 monitor bounds into a non-overlapping
/// global logical coordinate layout matching `MonitorInfo` (`x`/`y` logical, `width`/`height` physical).
pub fn layout_win32_monitors(specs: &[Win32MonitorSpec]) -> Vec<Win32MonitorMapping> {
    if specs.is_empty() {
        return Vec::new();
    }

    let mut mappings: Vec<Win32MonitorMapping> = specs
        .iter()
        .map(|s| Win32MonitorMapping {
            phys_bounds: s.phys_bounds,
            work_bounds: s.work_bounds,
            monitor: monitor_from_win32_bounds(
                s.id,
                s.name.clone(),
                s.phys_bounds,
                s.dpi,
                s.refresh_hz,
            ),
        })
        .collect();

    let n = mappings.len();
    let mut placed = vec![false; n];

    // Anchor at the Windows primary monitor (physical origin `(0, 0)`), or index 0 as fallback.
    let root_idx = mappings
        .iter()
        .position(|m| m.phys_bounds[0] == 0 && m.phys_bounds[1] == 0)
        .unwrap_or(0);
    let root_scale = mappings[root_idx].monitor.scale_factor.max(0.25);
    mappings[root_idx].monitor.x =
        (mappings[root_idx].phys_bounds[0] as f32 / root_scale).round() as i32;
    mappings[root_idx].monitor.y =
        (mappings[root_idx].phys_bounds[1] as f32 / root_scale).round() as i32;
    placed[root_idx] = true;

    // Iteratively place monitors adjacent in physical desktop space so logical edges touch cleanly.
    loop {
        let mut progress = false;
        for b in 0..n {
            if placed[b] {
                continue;
            }
            let [bl, bt, br, bb] = mappings[b].phys_bounds;
            let blw = mappings[b].monitor.logical_width().round() as i32;
            let blh = mappings[b].monitor.logical_height().round() as i32;

            let mut candidate: Option<(i32, i32)> = None;
            for a in 0..n {
                if !placed[a] {
                    continue;
                }
                let [al, at, ar, ab] = mappings[a].phys_bounds;
                let alx = mappings[a].monitor.x;
                let aly = mappings[a].monitor.y;
                let alw = mappings[a].monitor.logical_width().round() as i32;
                let alh = mappings[a].monitor.logical_height().round() as i32;
                let a_scale = mappings[a].monitor.scale_factor.max(0.25);

                let y_overlap = bt < ab && bb > at;
                let x_overlap = bl < ar && br > al;

                if y_overlap && (bl - ar).abs() <= 1 {
                    candidate = Some((
                        alx + alw,
                        aly + ((bt - at) as f32 / a_scale).round() as i32,
                    ));
                    break;
                }
                if y_overlap && (br - al).abs() <= 1 {
                    candidate = Some((
                        alx - blw,
                        aly + ((bt - at) as f32 / a_scale).round() as i32,
                    ));
                    break;
                }
                if x_overlap && (bt - ab).abs() <= 1 {
                    candidate = Some((
                        alx + ((bl - al) as f32 / a_scale).round() as i32,
                        aly + alh,
                    ));
                    break;
                }
                if x_overlap && (bb - at).abs() <= 1 {
                    candidate = Some((
                        alx + ((bl - al) as f32 / a_scale).round() as i32,
                        aly - blh,
                    ));
                    break;
                }
            }

            if let Some((lx, ly)) = candidate {
                mappings[b].monitor.x = lx;
                mappings[b].monitor.y = ly;
                placed[b] = true;
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }

    for (idx, is_placed) in placed.iter().enumerate() {
        if !is_placed {
            mappings[idx].monitor.x = mappings[idx].phys_bounds[0];
            mappings[idx].monitor.y = mappings[idx].phys_bounds[1];
        }
    }

    // Safety fallback: if an exotic mixed-DPI arrangement caused logical overlap,
    // physical origins are guaranteed disjoint because Windows DPI scale is always >= 1.0.
    if logical_monitors_overlap(&mappings) {
        for m in &mut mappings {
            m.monitor.x = m.phys_bounds[0];
            m.monitor.y = m.phys_bounds[1];
        }
    }

    mappings
}

fn logical_monitors_overlap(mappings: &[Win32MonitorMapping]) -> bool {
    for i in 0..mappings.len() {
        let a = &mappings[i].monitor;
        let ax0 = a.x;
        let ay0 = a.y;
        let ax1 = a.x + a.logical_width().round() as i32;
        let ay1 = a.y + a.logical_height().round() as i32;
        for other in &mappings[(i + 1)..] {
            let b = &other.monitor;
            let bx0 = b.x;
            let by0 = b.y;
            let bx1 = b.x + b.logical_width().round() as i32;
            let by1 = b.y + b.logical_height().round() as i32;
            if ax0 < bx1 && ax1 > bx0 && ay0 < by1 && ay1 > by0 {
                return true;
            }
        }
    }
    false
}

fn find_monitor_for_physical_point(
    x: i32,
    y: i32,
    monitors: &[Win32MonitorMapping],
) -> Option<&Win32MonitorMapping> {
    if let Some(exact) = monitors.iter().find(|m| {
        let [l, t, r, b] = m.phys_bounds;
        x >= l && x < r && y >= t && y < b
    }) {
        return Some(exact);
    }

    monitors.iter().min_by_key(|m| {
        let [l, t, r, b] = m.phys_bounds;
        let max_x = (r - 1).max(l);
        let max_y = (b - 1).max(t);
        let cx = x.clamp(l, max_x);
        let cy = y.clamp(t, max_y);
        let dx = i64::from(x) - i64::from(cx);
        let dy = i64::from(y) - i64::from(cy);
        dx * dx + dy * dy
    })
}

fn map_point_on_monitor(x: i32, y: i32, m: &Win32MonitorMapping) -> (f32, f32) {
    let scale = m.monitor.scale_factor.max(0.25);
    let lx = m.monitor.x as f32 + (x - m.phys_bounds[0]) as f32 / scale;
    let ly = m.monitor.y as f32 + (y - m.phys_bounds[1]) as f32 / scale;
    (lx, ly)
}

/// Converts a physical Win32 desktop point (e.g. from `GetCursorPos` under Per-Monitor DPI v2)
/// into global logical desktop coordinates.
pub fn physical_point_to_logical(x: i32, y: i32, monitors: &[Win32MonitorMapping]) -> (f32, f32) {
    match find_monitor_for_physical_point(x, y, monitors) {
        Some(m) => map_point_on_monitor(x, y, m),
        None => (x as f32, y as f32),
    }
}

/// Converts physical Win32 window bounds `[left, top, right, bottom]` into global logical
/// `(x, y, width, height)` coordinates.
pub fn physical_rect_to_logical(
    bounds: [i32; 4],
    monitors: &[Win32MonitorMapping],
) -> (i32, i32, u32, u32) {
    let [left, top, right, bottom] = bounds;
    if right <= left || bottom <= top {
        return (left, top, 0, 0);
    }
    if monitors.is_empty() {
        return normalize_win32_rect(left, top, right, bottom);
    }

    let Some(m_tl) = find_monitor_for_physical_point(left, top, monitors) else {
        return normalize_win32_rect(left, top, right, bottom);
    };
    let Some(m_br) = find_monitor_for_physical_point(right - 1, bottom - 1, monitors) else {
        return normalize_win32_rect(left, top, right, bottom);
    };

    let (lx0, ly0) = map_point_on_monitor(left, top, m_tl);
    let (lx1, ly1) = map_point_on_monitor(right, bottom, m_br);
    normalize_win32_rect(
        lx0.round() as i32,
        ly0.round() as i32,
        lx1.round() as i32,
        ly1.round() as i32,
    )
}

#[cfg(target_os = "windows")]
pub(super) unsafe fn enumerate_monitors() -> Vec<Win32MonitorMapping> {
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW,
        GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::core::{BOOL, PCWSTR};

    let mut specs: Vec<Win32MonitorSpec> = Vec::new();
    unsafe extern "system" fn callback(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<Win32MonitorSpec>) };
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
            let work = info.monitorInfo.rcWork;
            out.push(Win32MonitorSpec {
                id: hmon.0 as u64,
                name,
                phys_bounds: [rc.left, rc.top, rc.right, rc.bottom],
                work_bounds: [work.left, work.top, work.right, work.bottom],
                dpi: dpi_x,
                refresh_hz,
            });
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(callback),
            LPARAM(&mut specs as *mut _ as isize),
        );
    }
    layout_win32_monitors(&specs)
}

#[cfg(target_os = "windows")]
pub(super) unsafe fn monitor_bounds_for_window(
    hwnd: windows::Win32::Foundation::HWND,
    monitors: &[Win32MonitorMapping],
) -> Option<([i32; 4], [i32; 4])> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };

    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmon.0.is_null() {
        return None;
    }
    if let Some(m) = monitors.iter().find(|m| m.monitor.id == hmon.0 as u64) {
        return Some((m.phys_bounds, m.work_bounds));
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
        let rc = info.rcMonitor;
        let work = info.rcWork;
        return Some((
            [rc.left, rc.top, rc.right, rc.bottom],
            [work.left, work.top, work.right, work.bottom],
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_from_bounds_computes_scale_and_size() {
        let mon =
            monitor_from_win32_bounds(1, "\\\\.\\DISPLAY1".into(), [0, 0, 2560, 1440], 144, 144.0);
        assert_eq!(mon.width, 2560);
        assert_eq!(mon.height, 1440);
        assert!((mon.scale_factor - 1.5).abs() < 1e-4);
    }

    #[test]
    fn dpi_monitor_layout_and_coordinate_mapping_work_for_mixed_dpi() {
        let specs = vec![
            Win32MonitorSpec {
                id: 1,
                name: "\\\\.\\DISPLAY1".into(),
                phys_bounds: [0, 0, 2560, 1440],
                work_bounds: [0, 0, 2560, 1380],
                dpi: 144, // 1.5x -> logical 1707x960
                refresh_hz: 144.0,
            },
            Win32MonitorSpec {
                id: 2,
                name: "\\\\.\\DISPLAY2".into(),
                phys_bounds: [2560, 0, 4480, 1080],
                work_bounds: [2560, 0, 4480, 1080],
                dpi: 96, // 1.0x -> logical 1920x1080
                refresh_hz: 60.0,
            },
        ];

        let layout = layout_win32_monitors(&specs);
        assert_eq!(layout.len(), 2);
        assert_eq!((layout[0].monitor.x, layout[0].monitor.y), (0, 0));
        assert_eq!((layout[1].monitor.x, layout[1].monitor.y), (1707, 0));

        // Cursor on 150% monitor maps to logical space so `(lx - mon.x) * scale` recovers exact physical px.
        let (cx, cy) = physical_point_to_logical(1500, 900, &layout);
        assert!((cx - 1000.0).abs() < 1e-3);
        assert!((cy - 600.0).abs() < 1e-3);

        // Cursor on 100% right monitor maps relative to its logical origin 1707.
        let (cx2, cy2) = physical_point_to_logical(2660, 200, &layout);
        assert!((cx2 - 1807.0).abs() < 1e-3);
        assert!((cy2 - 200.0).abs() < 1e-3);

        // Window entirely on 150% monitor recovers exact physical size after `* scale`.
        let (wx, wy, ww, wh) = physical_rect_to_logical([300, 150, 1200, 750], &layout);
        assert_eq!((wx, wy, ww, wh), (200, 100, 600, 400));

        // Fullscreen window on 150% monitor (right == 2560 touches DISPLAY2) stays on DISPLAY1.
        let (fx, fy, fw, fh) = physical_rect_to_logical([0, 0, 2560, 1440], &layout);
        assert_eq!((fx, fy, fw, fh), (0, 0, 1707, 960));

        // Window entirely on 100% right monitor maps relative to 1707.
        let (rx, ry, rw, rh) = physical_rect_to_logical([2660, 100, 3460, 700], &layout);
        assert_eq!((rx, ry, rw, rh), (1807, 100, 800, 600));
    }

    #[test]
    fn diff_win32_monitors_detects_unchanged_resize_recreate_add_and_remove() {
        let base = layout_win32_monitors(&[
            Win32MonitorSpec {
                id: 1,
                name: "\\\\.\\DISPLAY1".into(),
                phys_bounds: [0, 0, 1920, 1080],
                work_bounds: [0, 0, 1920, 1040],
                dpi: 96,
                refresh_hz: 60.0,
            },
            Win32MonitorSpec {
                id: 2,
                name: "\\\\.\\DISPLAY2".into(),
                phys_bounds: [1920, 0, 3840, 1080],
                work_bounds: [1920, 0, 3840, 1080],
                dpi: 96,
                refresh_hz: 60.0,
            },
        ]);

        // Unchanged (except work_bounds taskbar height) produces an empty surface diff.
        let mut taskbar_only = base.clone();
        taskbar_only[0].work_bounds = [0, 0, 1920, 1000];
        assert!(diff_win32_monitors(&base, &taskbar_only).is_empty());

        // Pure resolution change on DISPLAY1 -> resized in place; DISPLAY2 shifted -> recreated.
        let resized_primary = layout_win32_monitors(&[
            Win32MonitorSpec {
                id: 1,
                name: "\\\\.\\DISPLAY1".into(),
                phys_bounds: [0, 0, 2560, 1440],
                work_bounds: [0, 0, 2560, 1400],
                dpi: 96,
                refresh_hz: 60.0,
            },
            Win32MonitorSpec {
                id: 2,
                name: "\\\\.\\DISPLAY2".into(),
                phys_bounds: [2560, 0, 4480, 1080],
                work_bounds: [2560, 0, 4480, 1080],
                dpi: 96,
                refresh_hz: 60.0,
            },
        ]);
        let diff = diff_win32_monitors(&base, &resized_primary);
        assert!(diff.removed.is_empty());
        assert!(diff.added.is_empty());
        assert_eq!(diff.resized.len(), 1);
        assert_eq!(diff.resized[0].monitor.id, 1);
        assert_eq!(diff.recreated.len(), 1);
        assert_eq!(diff.recreated[0].monitor.id, 2);

        // DPI change on DISPLAY1, DISPLAY2 unplugged, DISPLAY3 plugged in.
        let hotplug = layout_win32_monitors(&[
            Win32MonitorSpec {
                id: 1,
                name: "\\\\.\\DISPLAY1".into(),
                phys_bounds: [0, 0, 1920, 1080],
                work_bounds: [0, 0, 1920, 1040],
                dpi: 144,
                refresh_hz: 60.0,
            },
            Win32MonitorSpec {
                id: 3,
                name: "\\\\.\\DISPLAY3".into(),
                phys_bounds: [1920, 0, 3840, 1080],
                work_bounds: [1920, 0, 3840, 1080],
                dpi: 96,
                refresh_hz: 144.0,
            },
        ]);
        let diff2 = diff_win32_monitors(&base, &hotplug);
        assert_eq!(diff2.removed, vec![2]);
        assert!(diff2.resized.is_empty());
        assert_eq!(diff2.recreated.len(), 1);
        assert_eq!(diff2.recreated[0].monitor.id, 1);
        assert_eq!(diff2.added.len(), 1);
        assert_eq!(diff2.added[0].monitor.id, 3);
    }
}
