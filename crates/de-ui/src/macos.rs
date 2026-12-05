//! macOS-only settings window activation and dark title-bar appearance.

use iced::window;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSApplicationActivationPolicy, NSView,
};

/// Promotes the `--settings` process from the bundle's `LSUIElement` (`Accessory`)
/// activation policy to `Regular` and brings it forward before `iced` creates the window.
pub(crate) fn prepare_settings_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("prepare_settings_app called off the main thread");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    // `activateIgnoringOtherApps:` is supported on macOS 13+ (including 14–27) and
    // ensures a newly promoted `LSUIElement` subprocess surfaces above active windows.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Brings the settings application to the front when a duplicate `--settings` launch
/// signals the existing instance via the single-instance socket.
pub(crate) fn activate_settings_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("activate_settings_app called off the main thread");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Applies `NSAppearanceNameDarkAqua` to the native `NSWindow` so the macOS title bar
/// matches the dark visual theme in `DESIGN.md`.
pub(crate) fn apply_dark_titlebar(window: &dyn window::Window) {
    use iced::window::raw_window_handle::RawWindowHandle;

    if MainThreadMarker::new().is_none() {
        tracing::warn!("apply_dark_titlebar called off the main thread");
        return;
    }

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // SAFETY: `iced` passes a live `NSView` handle for the opened window on the main thread.
    let ns_view = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    let Some(ns_window) = ns_view.window() else {
        return;
    };
    // SAFETY: `NSAppearanceNameDarkAqua` is an AppKit constant available on macOS 10.14+.
    let appearance = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
    ns_window.setAppearance(appearance.as_deref());
}
