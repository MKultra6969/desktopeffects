//! Shared domain models for monitors, windows, cursor state, backends, and telemetry.

use serde::{Deserialize, Serialize};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use crate::presets::PresetKind;

/// User interface language; English is the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Eng,
    Rus,
}

impl Language {
    /// Picks the string for this language; English comes first.
    pub fn t(self, en: &'static str, ru: &'static str) -> &'static str {
        match self {
            Self::Eng => en,
            Self::Rus => ru,
        }
    }
}

/// Physical monitor descriptor reported by the platform backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: u64,
    pub name: String,
    pub x: i32,
    pub y: i32,
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
    /// DPI / fractional scale factor (must be > 0).
    pub scale_factor: f32,
    /// Refresh rate in Hz (e.g., 60.0, 144.0).
    pub refresh_hz: f32,
}

impl MonitorInfo {
    /// Width in logical pixels normalized by `scale_factor`.
    pub fn logical_width(&self) -> f32 {
        let scale = self.scale_factor.max(0.25);
        self.width as f32 / scale
    }

    /// Height in logical pixels normalized by `scale_factor`.
    pub fn logical_height(&self) -> f32 {
        let scale = self.scale_factor.max(0.25);
        self.height as f32 / scale
    }

    /// Target frame duration derived from `refresh_hz`, falling back to 60 Hz if invalid.
    pub fn target_frame_time(&self) -> Duration {
        let hz = if self.refresh_hz.is_finite() && self.refresh_hz >= 1.0 {
            self.refresh_hz
        } else {
            60.0
        };
        Duration::from_secs_f64(1.0 / hz as f64)
    }
}

/// Visible or tracked desktop window geometry and stacking order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowRect {
    /// Stable platform window identifier (XID on X11, internalId/uuid on KWin/GNOME, HWND on Windows).
    pub id: u64,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Stacking order where `0` is bottommost and `max` is topmost.
    pub z_order: u32,
    pub is_minimized: bool,
    pub is_fullscreen: bool,
    /// Excludes desktop background / shell panels from fullscreen pause triggers.
    pub is_desktop_or_panel: bool,
    /// True when the window is maximized (suppresses rounded corner cap on window top).
    pub is_maximized: bool,
    /// True when the window currently lives on a different virtual desktop/workspace.
    pub is_on_other_desktop: bool,
    /// Window class / app identifier (`WM_CLASS`, `resourceClass`, `wm_class`) for rules.
    pub app_class: String,
}

/// Active visual weather/particle scene mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SceneMode {
    #[default]
    Snow,
    Rain,
}

impl SceneMode {
    pub const ALL: [SceneMode; 2] = [SceneMode::Snow, SceneMode::Rain];

    pub fn label(self) -> &'static str {
        match self {
            Self::Snow => "Снег",
            Self::Rain => "Дождь",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Snow => Self::Rain,
            Self::Rain => Self::Snow,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u32)]
pub enum SnowStyle {
    #[default]
    Classic = 0,
    Snowstorm = 1,
    MinimalDots = 2,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u32)]
pub enum SnowShape {
    #[default]
    Classic = 0,
    Organic = 1,
    Geometric = 2,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GarlandPalette {
    #[default]
    Classic,
    WarmWhite,
    WinterIce,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GarlandMode {
    #[default]
    Twinkle,
    Wave,
    Chase,
    Steady,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClickEffectStyle {
    #[default]
    Fireworks,
    Snowflakes,
    Mixed,
}

/// Surface layer where rain droplets accumulate and slide.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RainDropSurface {
    #[default]
    Windows,
    Screen,
    Both,
}

/// Screen/window region where interactive glass condensation builds up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CondensationZone {
    #[default]
    Edges,
    Windows,
    WallpaperOnly,
    Fullscreen,
}

/// Visual crystal rendering style for desktop wallpaper ice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesktopIceStyle {
    #[default]
    Crystalline,
    Frosted,
    Cracked,
}

/// Optical backdrop tier for Liquid Glass refraction and frosted blur.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LiquidGlassMode {
    #[default]
    Procedural,
    Wallpaper,
    LiveScreen,
}

/// Live runtime status of the Liquid Glass optical backdrop pipeline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackdropStatus {
    #[default]
    ProceduralOnly,
    WallpaperActive,
    LiveCaptureActive,
    FallbackToWallpaper(String),
    FallbackToProcedural(String),
}

/// Decoded RGBA8 wallpaper or live-screen backdrop image shared with GPU renderers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackdropImage {
    pub width: u32,
    pub height: u32,
    pub rgba8: Arc<[u8]>,
    pub revision: u64,
    pub is_live: bool,
    /// `true` when the live capture stream includes our own overlay (e.g. compositors without
    /// per-window capture exclusion such as KDE Plasma < 6.6 or GNOME Wayland, or when the user
    /// keeps the overlay visible in screenshots). Triggers the GPU anti-feedback filter pass.
    pub includes_overlay: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SoundEventKind {
    #[default]
    IcicleSnap,
    IcicleShatter,
    SnowBrush,
    FireworkBurst,
    SnowBurst,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SoundEvent {
    pub kind: SoundEventKind,
    pub pitch_scale: f32,
    pub intensity: f32,
}

/// Frame pacing strategy for power and smoothness balance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PaceMode {
    /// Adapts dynamically between Calm (24-30 FPS), Lively (<=60 FPS), and Interactive (native/cap).
    #[default]
    Adaptive,
    /// Always runs at the configured preset/monitor FPS cap.
    Fixed,
}

impl PaceMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Adaptive => "Адаптивный (Pace)",
            Self::Fixed => "Фиксированный",
        }
    }
}

/// Global desktop cursor coordinates and velocity in logical pixels/sec.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorState {
    pub x: f32,
    pub y: f32,
    /// Horizontal velocity in px/sec for snow impulse calculation.
    pub vx: f32,
    /// Vertical velocity in px/sec for snow impulse calculation.
    pub vy: f32,
    /// Whether the primary pointer button is held.
    pub left_down: bool,
}

/// Active display/compositor backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionBackend {
    #[default]
    Auto,
    X11,
    KdeWayland,
    GnomeWayland,
    Windows,
    MacOS,
}

impl SessionBackend {
    /// Human-readable backend name for status cards and logs.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::X11 => "Linux X11",
            Self::KdeWayland => "KDE Plasma (Wayland)",
            Self::GnomeWayland => "GNOME (Wayland)",
            Self::Windows => "Windows",
            Self::MacOS => "macOS (Metal)",
        }
    }
}

impl FromStr for SessionBackend {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "x11" => Ok(Self::X11),
            "kde-wayland" | "kde_wayland" | "kde" => Ok(Self::KdeWayland),
            "gnome-wayland" | "gnome_wayland" | "gnome" => Ok(Self::GnomeWayland),
            "windows" | "win32" => Ok(Self::Windows),
            "macos" | "darwin" | "cocoa" | "metal" => Ok(Self::MacOS),
            other => Err(format!("unknown backend '{other}'")),
        }
    }
}

/// Installation/activation status of the bundled GNOME Shell extension.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GnomeExtensionStatus {
    #[default]
    NotApplicable,
    Active,
    NeedsRelogin,
    NotInstalled,
    Disabled,
    Error(String),
}

/// Live status of update checks and automatic/manual update installation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        url: String,
        can_auto_install: bool,
    },
    Downloading {
        version: String,
    },
    Installing {
        version: String,
    },
    Restarting {
        version: String,
    },
    InstalledNeedsRestart {
        version: String,
    },
    Failed(String),
}

/// Live daemon status snapshot returned to `--settings` UI over IPC.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeStatus {
    pub backend: SessionBackend,
    pub paused: bool,
    pub screen_locked: bool,
    pub on_battery: bool,
    pub effective_preset: PresetKind,
    pub average_fps: f32,
    pub per_monitor_fps: Vec<(String, f32)>,
    pub active_monitors: Vec<MonitorInfo>,
    pub gnome_extension_status: GnomeExtensionStatus,
    pub fullscreen_paused_by: Option<String>,
    pub current_pace: String,
    pub app_version: String,
    pub latest_version: Option<String>,
    pub update_url: Option<String>,
    pub update_available: bool,
    pub update_status: UpdateStatus,
    pub backdrop_status: BackdropStatus,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_backend_parses_macos_aliases_and_displays_metal() {
        for alias in ["macos", "MacOS", "darwin", "cocoa", "metal"] {
            assert_eq!(SessionBackend::from_str(alias), Ok(SessionBackend::MacOS));
        }
        assert_eq!(SessionBackend::MacOS.display_name(), "macOS (Metal)");
    }
}
