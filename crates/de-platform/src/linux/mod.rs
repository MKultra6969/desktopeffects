//! Linux platform backend modules (X11, KDE Wayland, GNOME Wayland, UPower, Tray).

pub mod autostart;
pub mod backdrop_capture;
mod bridge_types;
pub mod detect;
mod gnome_bridge;
pub mod gnome_wayland;
mod kwin_bridge;
#[cfg(feature = "pipewire-capture")]
pub mod pipewire_capture;
pub mod power;
mod services;
pub mod tray;
pub mod wallpaper;
mod wayland_common;
pub mod wayland_kde;
pub mod x11;

use crate::{OverlayBackend, PlatformError};
use de_core::presets::PresetKind;
use de_core::types::{Language, SessionBackend};

/// Instantiates the appropriate Linux overlay backend for the active (or overridden) session.
pub fn create_linux_overlay_backend(
    override_backend: Option<SessionBackend>,
    initial_preset: PresetKind,
    language: Language,
) -> Result<Box<dyn OverlayBackend>, PlatformError> {
    let backend = detect::detect_session_backend(override_backend);
    match backend {
        SessionBackend::X11 => Ok(Box::new(x11::X11OverlayBackend::connect(
            initial_preset,
            language,
        )?)),
        SessionBackend::KdeWayland => Ok(Box::new(
            wayland_kde::KdeWaylandOverlayBackend::connect(initial_preset, language)?,
        )),
        SessionBackend::GnomeWayland => Ok(Box::new(
            gnome_wayland::GnomeWaylandOverlayBackend::connect(initial_preset, language)?,
        )),
        other => Err(PlatformError::UnsupportedSession(format!(
            "{} is not a Linux backend",
            other.display_name()
        ))),
    }
}
