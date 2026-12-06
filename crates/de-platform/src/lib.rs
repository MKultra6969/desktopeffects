//! Platform abstraction layer for desktop overlays, window tracking, cursor tracking,
//! power status, system tray, and desktop notifications.

pub mod backdrop_common;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod macos;
pub mod windows;

#[cfg(target_os = "linux")]
pub use linux::autostart;
#[cfg(target_os = "macos")]
pub use macos::autostart;
#[cfg(target_os = "windows")]
pub use windows::autostart;

use de_core::config::SceneConfig;
use de_core::presets::PresetKind;
use de_core::types::{
    BackdropImage, BackdropStatus, CursorState, GnomeExtensionStatus, Language, MonitorInfo,
    SceneMode, SessionBackend, WindowRect,
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use thiserror::Error;

/// Errors returned by platform backends.
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("unsupported desktop session: {0}")]
    UnsupportedSession(String),
    #[error("platform initialization failed: {0}")]
    InitFailed(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Snapshot of desktop state provided by a platform backend.
#[derive(Debug, Clone, Default)]
pub struct DesktopSnapshot {
    pub monitors: Vec<MonitorInfo>,
    pub windows: Vec<WindowRect>,
    pub cursor: CursorState,
    pub on_battery: bool,
    pub gnome_extension_status: GnomeExtensionStatus,
}

/// Native window + display handle pair for a single monitor's transparent overlay.
#[derive(Debug, Clone)]
pub struct OverlayTarget {
    pub monitor: MonitorInfo,
    pub display_handle: RawDisplayHandle,
    pub window_handle: RawWindowHandle,
    #[cfg(target_os = "macos")]
    pub wallpaper_window_handle: Option<RawWindowHandle>,
}

/// User action triggered from the system tray or GNOME Shell fallback panel button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    TogglePaused,
    SetPaused(bool),
    SelectPreset(PresetKind),
    SelectScene(SceneMode),
    ToggleMix,
    BlowAway,
    DropAllIcicles,
    RegrowAllIcicles,
    ToggleGarland,
    ToggleSound,
    OpenSettings,
    ReloadConfig,
    Quit,
}

/// Lifecycle and desktop-tracking events emitted by an active overlay backend.
#[derive(Debug, Clone)]
pub enum OverlayEvent {
    /// A new monitor overlay surface was created and configured.
    SurfaceReady(OverlayTarget),
    /// An existing monitor overlay changed physical dimensions or scale.
    SurfaceResized {
        monitor_id: u64,
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    /// A monitor overlay is closing; caller must drop its `wgpu::Surface` then call `ack_surface_destroyed`.
    SurfaceRemoved { monitor_id: u64 },
    /// Updated stacking-ordered window geometry and states.
    WindowsUpdated(Vec<WindowRect>),
    /// Updated global cursor position and velocity.
    CursorUpdated(CursorState),
    /// Primary button press in global logical desktop coordinates.
    LeftClick { x: f32, y: f32 },
    /// User asked to scoop a snowball at the current cursor position.
    PickupSnowball,
    /// The user released the snowball pickup button or key.
    ReleaseSnowball,
    /// System AC/battery status changed (`true` = running on battery).
    BatteryChanged(bool),
    /// Desktop screen lock / screensaver status changed (`true` = screen locked).
    ScreenLockedChanged(bool),
    /// Averaged lower-quarter wallpaper tint color `[r, g, b]` in `0.0..=1.0`.
    WallpaperTintUpdated([f32; 3]),
    /// Decoded desktop wallpaper RGBA8 image for Tier 2 Liquid Glass refraction/blur.
    WallpaperImageUpdated(BackdropImage),
    /// Per-monitor live captured RGBA8 backdrop for opt-in Tier 3 Liquid Glass.
    LiveBackdropUpdated { monitor_id: u64, image: BackdropImage },
    /// Live runtime status of the Liquid Glass backdrop pipeline.
    BackdropStatusChanged(BackdropStatus),
    /// User clicked an item in the tray or GNOME panel indicator.
    TrayCommand(TrayCommand),
    /// GNOME Shell extension state updated.
    GnomeStatusChanged(GnomeExtensionStatus),
}

/// Contract implemented by OS-specific transparent overlay backends.
pub trait OverlayBackend {
    fn backend_kind(&self) -> SessionBackend;

    fn gnome_extension_status(&self) -> GnomeExtensionStatus {
        GnomeExtensionStatus::NotApplicable
    }

    /// Returns all currently ready per-monitor overlay targets.
    fn overlay_targets(&self) -> Vec<OverlayTarget>;

    /// Pumps pending compositor/display-server events without blocking rendering.
    fn pump_events(&mut self) -> Result<Vec<OverlayEvent>, PlatformError>;

    /// Updates tray/panel menu state (pause checkmark and active preset radio item).
    fn sync_tray_state(&self, _paused: bool, _preset: PresetKind) {}

    /// Updates tray/panel active weather scene & mix state.
    fn sync_tray_scene(&self, _scene: &SceneConfig) {}

    /// Updates tray checkmarks for the garland and audio effects.
    fn sync_tray_effects(&self, _garland: bool, _sound: bool) {}

    /// Updates the tray/panel menu language.
    fn sync_tray_language(&mut self, _language: Language) {}

    /// Updates whether the overlay is visible in screenshots / screen captures.
    fn set_show_in_screenshots(&mut self, _show: bool) {}

    /// Enables or disables opt-in Tier 3 live screen backdrop capture.
    fn set_live_capture(&mut self, _enabled: bool, _fps: u32, _show_in_screenshots: bool) {}

    /// Releases the retired native window/surface once its `wgpu::Surface` has been dropped.
    fn ack_surface_destroyed(&mut self, monitor_id: u64);
}

/// Legacy/Milestone 2 window & cursor tracker trait contract.
pub trait PlatformBackend {
    fn backend_kind(&self) -> SessionBackend;
    fn poll_snapshot(&mut self) -> Result<DesktopSnapshot, PlatformError>;
}

fn show_notification(summary: &str, body: &str, context: &str) {
    let mut notification = notify_rust::Notification::new();
    notification.summary(summary).body(body).appname("desktopeffects");
    #[cfg(target_os = "windows")]
    if let Some(aumid) = windows::ensure_toast_aumid() {
        notification.app_id(aumid);
    }
    if let Err(err) = notification.show() {
        tracing::warn!(?err, "Failed to display {context} notification");
    }
}

/// Sends a non-fatal desktop notification when Battery Saver lowers the graphics preset.
pub fn notify_battery_saver(preset: PresetKind, language: Language) {
    let body = match language {
        Language::Eng => format!(
            "Running on battery: snow quality was automatically lowered to the {} preset.",
            preset.label()
        ),
        Language::Rus => format!(
            "Питание от батареи: качество снега автоматически снижено до пресета {}.",
            preset.label()
        ),
    };
    show_notification(
        language.t(
            "DesktopEffects: Battery saver",
            "DesktopEffects: Режим экономии батареи",
        ),
        &body,
        "battery saver",
    );
}

/// Sends a non-fatal desktop notification when a newer GitHub release exists.
pub fn notify_update_available(version: &str, url: &str, language: Language) {
    let body = match language {
        Language::Eng => format!(
            "Version {version} is available. Open the release page to download the update:\n{url}"
        ),
        Language::Rus => {
            format!("Доступна версия {version}. Страница релиза для скачивания обновления:\n{url}")
        }
    };
    show_notification(
        language.t(
            "DesktopEffects: update available",
            "DesktopEffects: доступно обновление",
        ),
        &body,
        "update",
    );
}

/// Sends a non-fatal desktop notification after an automatic update finishes installing.
pub fn notify_update_installed(version: &str, language: Language) {
    let body = match language {
        Language::Eng => format!(
            "DesktopEffects was updated to v{version} and is restarting to apply the update."
        ),
        Language::Rus => {
            format!("DesktopEffects обновлён до v{version} и перезапускается для применения.")
        }
    };
    show_notification(
        language.t("DesktopEffects updated", "DesktopEffects обновлён"),
        &body,
        "update installed",
    );
}

/// Opens a URL with the platform's default browser.
pub fn open_url(url: &str) {
    #[cfg(target_os = "linux")]
    {
        if let Err(err) = std::process::Command::new("xdg-open").arg(url).spawn() {
            tracing::warn!(?err, %url, "Failed to open URL");
        }
    }
    #[cfg(target_os = "windows")]
    {
        windows::open_url_win32(url);
    }
    #[cfg(target_os = "macos")]
    {
        if let Err(err) = std::process::Command::new("open").arg(url).spawn() {
            tracing::warn!(?err, %url, "Failed to open URL");
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = url;
    }
}

/// Renders the procedural winter snowflake app icon at `size x size` pixels and writes it as a PNG.
pub fn export_app_icon_png(path: &std::path::Path, size: u32) -> Result<(), PlatformError> {
    let size = size.max(1);
    let rgba = de_core::icon::generate_snowflake_rgba(size);
    let img = image::RgbaImage::from_raw(size, size, rgba).ok_or_else(|| {
        PlatformError::InitFailed(format!(
            "failed to build {size}x{size} RGBA application icon buffer"
        ))
    })?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    img.save_with_format(path, image::ImageFormat::Png)
        .map_err(|err| {
            PlatformError::InitFailed(format!(
                "failed to write icon PNG to {}: {err}",
                path.display()
            ))
        })?;
    Ok(())
}

/// Instantiates the active OS overlay backend (`Linux`, `Windows`, or `macOS`).
pub fn create_platform_overlay_backend(
    override_backend: Option<SessionBackend>,
    initial_preset: PresetKind,
    language: Language,
) -> Result<Box<dyn OverlayBackend>, PlatformError> {
    #[cfg(target_os = "linux")]
    {
        linux::create_linux_overlay_backend(override_backend, initial_preset, language)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = override_backend;
        Ok(Box::new(windows::WindowsOverlayBackend::connect(
            initial_preset,
            language,
        )?))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = override_backend;
        Ok(Box::new(macos::MacOSOverlayBackend::connect(
            initial_preset,
            language,
        )?))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (override_backend, initial_preset, language);
        Err(PlatformError::UnsupportedSession(
            "current OS is not supported".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_app_icon_png_writes_valid_png() {
        let dir = std::env::temp_dir().join(format!(
            "de-platform-export-icon-test-{}",
            std::process::id()
        ));
        let path = dir.join("nested").join("AppIcon.png");
        let _ = std::fs::remove_dir_all(&dir);

        export_app_icon_png(&path, 64).expect("icon PNG export should succeed");
        let decoded = image::open(&path)
            .expect("exported PNG should decode cleanly")
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (64, 64));
        assert!(decoded.get_pixel(32, 32)[3] > 200);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
