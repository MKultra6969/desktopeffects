//! Shared D-Bus bridge payload types and helpers for KDE (`KWinBridge`) and GNOME (`GnomeBridge`).

use de_core::policy::{is_own_overlay_class, update_cursor_velocity};
use de_core::types::{CursorState, WindowRect};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct BridgeWindow {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub z_order: u32,
    pub is_minimized: bool,
    pub is_fullscreen: bool,
    pub is_desktop_or_panel: bool,
    #[serde(default)]
    pub is_maximized: bool,
    #[serde(default)]
    pub is_on_other_desktop: bool,
    pub app_class: String,
}

#[derive(Debug, Deserialize)]
pub struct BridgePayload {
    pub windows: Vec<BridgeWindow>,
    pub cursor_x: f32,
    pub cursor_y: f32,
    #[serde(default)]
    pub exclude_from_capture_supported: bool,
}

/// Stable 64-bit FNV-1a hash used to turn string window IDs (e.g. KWin UUIDs) into `u64`.
pub fn stable_window_id(raw_id: &str) -> u64 {
    if let Ok(num) = raw_id.parse::<u64>() {
        return num;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in raw_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Validates a click-effect position received over D-Bus.
pub fn sanitize_click_pos(x: f32, y: f32) -> Option<[f32; 2]> {
    (x.is_finite() && y.is_finite()).then_some([x, y])
}

/// Converts a parsed bridge JSON payload into `Vec<WindowRect>` and smoothed `CursorState`.
pub fn convert_bridge_payload(
    payload: BridgePayload,
    prev_cursor: CursorState,
    dt_secs: f32,
) -> (Vec<WindowRect>, CursorState) {
    let windows = payload
        .windows
        .into_iter()
        .filter(|w| !is_own_overlay_class(&w.app_class))
        .map(|w| WindowRect {
            id: stable_window_id(&w.id),
            x: w.x,
            y: w.y,
            width: w.width,
            height: w.height,
            z_order: w.z_order,
            is_minimized: w.is_minimized,
            is_fullscreen: w.is_fullscreen,
            is_desktop_or_panel: w.is_desktop_or_panel,
            is_maximized: w.is_maximized,
            is_on_other_desktop: w.is_on_other_desktop,
            app_class: w.app_class,
        })
        .collect();

    let cursor = update_cursor_velocity(prev_cursor, payload.cursor_x, payload.cursor_y, dt_secs);
    (windows, cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_effect_coordinates_must_be_finite() {
        assert_eq!(sanitize_click_pos(-12.5, 900.0), Some([-12.5, 900.0]));
        assert_eq!(sanitize_click_pos(f32::NAN, 0.0), None);
        assert_eq!(sanitize_click_pos(0.0, f32::INFINITY), None);
    }

    #[test]
    fn parses_bridge_payload_and_filters_own_overlay() {
        let json = r#"{
            "windows": [
                {
                    "id": "{1111-2222}",
                    "x": 0, "y": 0, "width": 1920, "height": 48,
                    "z_order": 0, "is_minimized": false, "is_fullscreen": false,
                    "is_desktop_or_panel": true, "app_class": "plasmashell"
                },
                {
                    "id": "{3333-4444}",
                    "x": 100, "y": 120, "width": 800, "height": 600,
                    "z_order": 1, "is_minimized": false, "is_fullscreen": false,
                    "is_desktop_or_panel": false, "app_class": "org.kde.konsole"
                },
                {
                    "id": "{9999-0000}",
                    "x": 0, "y": 0, "width": 1920, "height": 1080,
                    "z_order": 2, "is_minimized": false, "is_fullscreen": true,
                    "is_desktop_or_panel": false, "app_class": "org.desktopeffects.overlay"
                }
            ],
            "cursor_x": 450.0,
            "cursor_y": 320.0
        }"#;

        let payload: BridgePayload = serde_json::from_str(json).unwrap();
        let (wins, cursor) = convert_bridge_payload(payload, CursorState::default(), 0.016);
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].app_class, "plasmashell");
        assert!(wins[0].is_desktop_or_panel);
        assert_eq!(wins[1].app_class, "org.kde.konsole");
        assert_ne!(wins[1].id, 0);
        assert!((cursor.x - 450.0).abs() < 1e-3);
    }
}
