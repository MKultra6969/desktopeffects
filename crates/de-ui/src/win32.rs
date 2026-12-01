//! Windows-only title-bar theming.

use iced::Color;
use iced::window;

use crate::theme::{BG_WINDOW, BORDER_SUBTLE};

pub(crate) fn apply_dark_frame(window: &dyn window::Window) {
    use iced::window::raw_window_handle::RawWindowHandle;

    #[link(name = "dwmapi", kind = "raw-dylib")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const u32, size: u32) -> i32;
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    // COLORREF is 0x00BBGGRR.
    let colorref = |c: Color| {
        let [r, g, b, _] = c.into_rgba8();
        u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
    };

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get();
    for (attr, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, 1),
        (DWMWA_CAPTION_COLOR, colorref(BG_WINDOW)),
        (DWMWA_BORDER_COLOR, colorref(BORDER_SUBTLE)),
    ] {
        // Older Windows 10 builds reject 34/35; the HRESULT is ignored on purpose.
        // SAFETY: `hwnd` is the live window handed to us by iced; `value` outlives the call.
        let _ = unsafe { DwmSetWindowAttribute(hwnd, attr, &value, 4) };
    }
}
