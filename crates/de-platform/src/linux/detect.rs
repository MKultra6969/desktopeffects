//! Linux desktop session detection (`X11`, `KDE Wayland`, `GNOME Wayland`).

use de_core::types::SessionBackend;

/// Detects the active Linux desktop session from `XDG_SESSION_TYPE` and `XDG_CURRENT_DESKTOP`.
pub fn detect_session_backend(override_backend: Option<SessionBackend>) -> SessionBackend {
    let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    detect_session_backend_from(override_backend, &session_type, &desktop)
}

/// Pure helper for detecting backend from explicit session/desktop strings.
pub fn detect_session_backend_from(
    override_backend: Option<SessionBackend>,
    session_type: &str,
    desktop: &str,
) -> SessionBackend {
    if let Some(backend) = override_backend
        && backend != SessionBackend::Auto
    {
        return backend;
    }

    let session_type = session_type.to_ascii_lowercase();
    let desktop = desktop.to_ascii_lowercase();

    match session_type.as_str() {
        "x11" => SessionBackend::X11,
        "wayland" => {
            if desktop.contains("kde") || desktop.contains("plasma") {
                SessionBackend::KdeWayland
            } else if desktop.contains("gnome") {
                SessionBackend::GnomeWayland
            } else {
                SessionBackend::KdeWayland
            }
        }
        _ => SessionBackend::X11,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_x11_kde_and_gnome() {
        assert_eq!(
            detect_session_backend_from(None, "x11", "KDE"),
            SessionBackend::X11
        );
        assert_eq!(
            detect_session_backend_from(None, "wayland", "KDE"),
            SessionBackend::KdeWayland
        );
        assert_eq!(
            detect_session_backend_from(None, "wayland", "ubuntu:GNOME"),
            SessionBackend::GnomeWayland
        );
        assert_eq!(
            detect_session_backend_from(Some(SessionBackend::X11), "wayland", "GNOME"),
            SessionBackend::X11
        );
    }
}
