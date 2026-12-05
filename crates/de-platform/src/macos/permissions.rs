//! macOS TCC permissions inspection (`AXIsProcessTrusted`, `CGPreflightScreenCaptureAccess`).
//!
//! All checks in [`check_permissions`] are strictly read-only and never trigger
//! macOS system permission prompts.

/// Snapshot of macOS Transparency, Consent, and Control (TCC) permissions relevant to DesktopEffects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MacPermissionsStatus {
    /// Whether the process is trusted for Accessibility (`AXIsProcessTrusted`),
    /// required for global mouse clicks and snowball scooping on macOS 15-27.
    pub accessibility_trusted: bool,
    /// Whether Screen Recording access has already been granted (`CGPreflightScreenCaptureAccess`),
    /// required only for opt-in Tier 3 Live Screen backdrop capture (Milestone 2).
    pub screen_recording_granted: bool,
}

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

/// Queries macOS Accessibility and Screen Recording permissions without displaying any prompts.
#[cfg(target_os = "macos")]
pub fn check_permissions() -> MacPermissionsStatus {
    // SAFETY: `AXIsProcessTrusted` takes no arguments and performs a read-only trust check
    // without prompting the user.
    let accessibility_trusted = unsafe { AXIsProcessTrusted() };
    let screen_recording_granted = objc2_core_graphics::CGPreflightScreenCaptureAccess();
    MacPermissionsStatus {
        accessibility_trusted,
        screen_recording_granted,
    }
}

/// Returns default (ungranted) permissions status on non-macOS targets.
#[cfg(not(target_os = "macos"))]
pub fn check_permissions() -> MacPermissionsStatus {
    MacPermissionsStatus::default()
}

/// Requests Screen Recording permission from macOS via `CGRequestScreenCaptureAccess`.
///
/// Only intended for explicit user opt-in to Tier 3 Live Screen capture (Milestone 2).
#[cfg(target_os = "macos")]
#[allow(dead_code)]
pub fn request_screen_capture_access() -> bool {
    objc2_core_graphics::CGRequestScreenCaptureAccess()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_status_defaults_to_ungranted() {
        let status = MacPermissionsStatus::default();
        assert!(!status.accessibility_trusted);
        assert!(!status.screen_recording_granted);
        assert_eq!(
            status,
            MacPermissionsStatus {
                accessibility_trusted: false,
                screen_recording_granted: false,
            }
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_check_permissions_returns_default() {
        assert_eq!(check_permissions(), MacPermissionsStatus::default());
    }
}
