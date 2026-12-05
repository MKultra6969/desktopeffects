//! Hidden top-level Win32 session window for screen-lock (`WM_WTSSESSION_CHANGE`)
//! and graceful Windows logoff/shutdown (`WM_QUERYENDSESSION` / `WM_ENDSESSION`) notifications.

use std::sync::mpsc;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, RegisterClassExW,
    WINDOW_EX_STYLE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_QUERYENDSESSION,
    WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows::core::w;

use crate::PlatformError;

pub(super) enum SessionWindowEvent {
    ScreenLocked(bool),
    SessionEnding,
    DisplayChanged,
}

/// RAII wrapper around the hidden top-level session message window.
///
/// Uses a top-level `WS_POPUP` window (never shown, NOT `HWND_MESSAGE`) because Windows
/// only delivers `WM_WTSSESSION_CHANGE`, `WM_QUERYENDSESSION`, and `WM_ENDSESSION` to
/// top-level windows.
pub(super) struct SessionWindow {
    hwnd: HWND,
    rx: mpsc::Receiver<SessionWindowEvent>,
    tx_ptr: *mut mpsc::Sender<SessionWindowEvent>,
    wts_registered: bool,
}

impl SessionWindow {
    pub(super) unsafe fn create(hinstance: HINSTANCE) -> Result<Self, PlatformError> {
        let session_class = w!("DesktopEffectsSessionClass");
        let session_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(session_wnd_proc),
            hInstance: hinstance,
            lpszClassName: session_class,
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&session_wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                session_class,
                w!("desktopeffects-session"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(|e| PlatformError::InitFailed(format!("CreateWindowExW(session): {e}")))?;

        let (tx, rx) = mpsc::channel();
        let tx_ptr = Box::into_raw(Box::new(tx));
        unsafe {
            set_window_userdata(hwnd, tx_ptr as isize);
        }

        let wts_registered =
            match unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(
                        ?err,
                        "WTSRegisterSessionNotification failed; screen-lock auto-pause unavailable"
                    );
                    false
                }
            };

        Ok(Self {
            hwnd,
            rx,
            tx_ptr,
            wts_registered,
        })
    }

    pub(super) fn try_recv(&self) -> Option<SessionWindowEvent> {
        self.rx.try_recv().ok()
    }
}

impl Drop for SessionWindow {
    fn drop(&mut self) {
        if self.wts_registered {
            let _ = unsafe { WTSUnRegisterSessionNotification(self.hwnd) };
        }
        unsafe {
            set_window_userdata(self.hwnd, 0);
            let _ = DestroyWindow(self.hwnd);
            if !self.tx_ptr.is_null() {
                drop(Box::from_raw(self.tx_ptr));
                self.tx_ptr = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(target_pointer_width = "64")]
unsafe fn set_window_userdata(hwnd: HWND, value: isize) {
    use windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW;
    let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, value) };
}

#[cfg(target_pointer_width = "32")]
unsafe fn set_window_userdata(hwnd: HWND, value: isize) {
    use windows::Win32::UI::WindowsAndMessaging::SetWindowLongW;
    let _ = unsafe { SetWindowLongW(hwnd, GWLP_USERDATA, value as i32) };
}

#[cfg(target_pointer_width = "64")]
unsafe fn get_window_userdata(hwnd: HWND) -> isize {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW;
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) }
}

#[cfg(target_pointer_width = "32")]
unsafe fn get_window_userdata(hwnd: HWND) -> isize {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowLongW;
    unsafe { GetWindowLongW(hwnd, GWLP_USERDATA) as isize }
}

unsafe extern "system" fn session_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_WTSSESSION_CHANGE => {
            let locked = match wparam.0 as u32 {
                WTS_SESSION_LOCK => Some(true),
                WTS_SESSION_UNLOCK => Some(false),
                _ => None,
            };
            if let Some(locked) = locked {
                let ptr = unsafe { get_window_userdata(hwnd) }
                    as *const mpsc::Sender<SessionWindowEvent>;
                if let Some(tx) = unsafe { ptr.as_ref() } {
                    let _ = tx.send(SessionWindowEvent::ScreenLocked(locked));
                }
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                let ptr = unsafe { get_window_userdata(hwnd) }
                    as *const mpsc::Sender<SessionWindowEvent>;
                if let Some(tx) = unsafe { ptr.as_ref() } {
                    let _ = tx.send(SessionWindowEvent::SessionEnding);
                }
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            let ptr =
                unsafe { get_window_userdata(hwnd) } as *const mpsc::Sender<SessionWindowEvent>;
            if let Some(tx) = unsafe { ptr.as_ref() } {
                let _ = tx.send(SessionWindowEvent::DisplayChanged);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
