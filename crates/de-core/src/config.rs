//! Persistent user configuration (`~/.config/desktopeffects/config.toml`).

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

use crate::presets::{PresetKind, PresetTable, SnowQualitySettings};

/// Errors encountered while reading or writing configuration files.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not resolve user configuration directory")]
    MissingConfigDir,
    #[error("configuration I/O failed at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse TOML configuration at {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to serialize TOML configuration: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Action taken when an un-blacklisted fullscreen application is active.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FullscreenAction {
    #[default]
    Pause,
    ReduceFps(u32),
    Ignore,
}

/// Snow physics and visual parameters adjustable live from the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnowConfig {
    pub intensity: f32,
    pub flake_size_px: f32,
    /// `0.0` = realistic soft bokeh, `1.0` = sharp stylized 6-pointed snowflake.
    pub style_mix: f32,
    /// Master opacity multiplier for falling snow and drifts (`0.0..=1.0`).
    pub opacity: f32,
    pub wind_strength: f32,
    pub wind_direction_deg: f32,
    pub gustiness: f32,
    pub accumulation_rate: f32,
    pub max_drift_height_px: f32,
    pub avalanche_rate: f32,
    pub melt_rate: f32,
    pub cursor_radius_px: f32,
    pub cursor_force: f32,
    pub window_shake_sensitivity: f32,
}

impl Default for SnowConfig {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            flake_size_px: 5.5,
            style_mix: 0.35,
            opacity: 1.0,
            wind_strength: 28.0,
            wind_direction_deg: 15.0,
            gustiness: 0.35,
            accumulation_rate: 1.0,
            max_drift_height_px: 26.0,
            avalanche_rate: 0.65,
            melt_rate: 0.12,
            cursor_radius_px: 85.0,
            cursor_force: 1.0,
            window_shake_sensitivity: 1.0,
        }
    }
}

impl SnowConfig {
    /// Clamps numeric sliders to safe runtime bounds.
    pub fn clamp(&mut self) {
        self.intensity = self.intensity.clamp(0.0, 3.0);
        self.flake_size_px = self.flake_size_px.clamp(1.0, 24.0);
        self.style_mix = self.style_mix.clamp(0.0, 1.0);
        self.opacity = self.opacity.clamp(0.0, 1.0);
        self.wind_strength = self.wind_strength.clamp(-300.0, 300.0);
        self.wind_direction_deg = self.wind_direction_deg.rem_euclid(360.0);
        self.gustiness = self.gustiness.clamp(0.0, 2.0);
        self.accumulation_rate = self.accumulation_rate.clamp(0.0, 3.0);
        self.max_drift_height_px = self.max_drift_height_px.clamp(0.0, 120.0);
        self.avalanche_rate = self.avalanche_rate.clamp(0.0, 2.0);
        self.melt_rate = self.melt_rate.clamp(0.0, 2.0);
        self.cursor_radius_px = self.cursor_radius_px.clamp(0.0, 400.0);
        self.cursor_force = self.cursor_force.clamp(0.0, 4.0);
        self.window_shake_sensitivity = self.window_shake_sensitivity.clamp(0.0, 4.0);
    }
}

/// Winter atmosphere overlays (icicles, screen-edge frost, blizzard haze, time-of-day tint).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AtmosphereConfig {
    pub icicles_enabled: bool,
    pub icicle_max_length_px: f32,
    pub frost_enabled: bool,
    pub frost_density: f32,
    pub fog_blizzard_intensity: f32,
    pub time_of_day_tint: bool,
}

impl Default for AtmosphereConfig {
    fn default() -> Self {
        Self {
            icicles_enabled: true,
            icicle_max_length_px: 38.0,
            frost_enabled: true,
            frost_density: 0.45,
            fog_blizzard_intensity: 0.25,
            time_of_day_tint: false,
        }
    }
}

impl AtmosphereConfig {
    pub fn clamp(&mut self) {
        self.icicle_max_length_px = self.icicle_max_length_px.clamp(4.0, 140.0);
        self.frost_density = self.frost_density.clamp(0.0, 1.0);
        self.fog_blizzard_intensity = self.fog_blizzard_intensity.clamp(0.0, 1.0);
    }
}

/// Performance, fullscreen rules, and battery saver settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceConfig {
    /// `0` means automatic (native monitor refresh or preset target).
    pub fps_cap: u32,
    pub fullscreen_action: FullscreenAction,
    /// `app_class` entries that never trigger fullscreen pause/throttle.
    pub fullscreen_blacklist: Vec<String>,
    /// Optional `app_class` entries that always trigger fullscreen action when maximized/fullscreen.
    pub fullscreen_whitelist: Vec<String>,
    pub battery_saver_enabled: bool,
    pub battery_preset: PresetKind,
    pub battery_notify: bool,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            fps_cap: 0,
            fullscreen_action: FullscreenAction::Pause,
            fullscreen_blacklist: Vec::new(),
            fullscreen_whitelist: Vec::new(),
            battery_saver_enabled: true,
            battery_preset: PresetKind::Low,
            battery_notify: true,
        }
    }
}

/// Per-monitor override keyed by monitor connector/output name (e.g., `DP-1`, `HDMI-A-1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorOverride {
    pub enabled: bool,
    pub fps_cap_override: Option<u32>,
}

impl Default for MonitorOverride {
    fn default() -> Self {
        Self {
            enabled: true,
            fps_cap_override: None,
        }
    }
}

/// Top-level `desktopeffects` configuration stored in TOML.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub active_preset: PresetKind,
    pub quality: SnowQualitySettings,
    pub snow: SnowConfig,
    pub atmosphere: AtmosphereConfig,
    pub performance: PerformanceConfig,
    pub monitors: BTreeMap<String, MonitorOverride>,
}

impl Default for Config {
    fn default() -> Self {
        let mut cfg = Self {
            active_preset: PresetKind::Mid,
            quality: SnowQualitySettings::default(),
            snow: SnowConfig::default(),
            atmosphere: AtmosphereConfig::default(),
            performance: PerformanceConfig::default(),
            monitors: BTreeMap::new(),
        };
        cfg.apply_preset(PresetKind::Mid);
        cfg
    }
}

impl Config {
    /// Returns the default XDG configuration file path (`~/.config/desktopeffects/config.toml`).
    pub fn default_config_path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("org", "desktopeffects", "desktopeffects")
            .ok_or(ConfigError::MissingConfigDir)?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    /// Loads configuration from `default_config_path()`, or returns `Config::default()` if missing.
    pub fn load_or_default() -> Result<Self, ConfigError> {
        let path = Self::default_config_path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        Self::load_from_path(&path)
    }

    /// Loads and validates configuration from an explicit file path.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let raw = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut cfg: Self = toml::from_str(&raw).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        cfg.validate();
        Ok(cfg)
    }

    /// Persists configuration to `default_config_path()`.
    pub fn save(&self) -> Result<PathBuf, ConfigError> {
        let path = Self::default_config_path()?;
        self.save_to_path(&path)?;
        Ok(path)
    }

    /// Persists configuration atomically (via temp file + rename) to `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut normalized = self.clone();
        normalized.validate();
        let body = toml::to_string_pretty(&normalized)?;
        let tmp_path = path.with_extension("toml.tmp");
        fs::write(&tmp_path, body).map_err(|source| ConfigError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        fs::rename(&tmp_path, path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(())
    }

    /// Applies one of the built-in quality presets and syncs dependent atmosphere toggles.
    pub fn apply_preset(&mut self, preset: PresetKind) {
        self.active_preset = preset;
        if preset == PresetKind::Custom {
            self.validate();
            return;
        }
        let quality = PresetTable::builtin().get(preset).clone();
        self.atmosphere.icicles_enabled = quality.icicles_enabled;
        self.atmosphere.frost_enabled = quality.frost_enabled;
        self.atmosphere.time_of_day_tint = quality.time_of_day_tint_enabled;
        self.quality = quality;
        self.validate();
    }

    /// Returns whether a monitor with `name` is enabled in config (defaults to `true`).
    pub fn is_monitor_enabled(&self, name: &str) -> bool {
        self.monitors
            .get(name)
            .map(|entry| entry.enabled)
            .unwrap_or(true)
    }

    /// Normalizes all nested fields into valid ranges.
    pub fn validate(&mut self) {
        self.quality = self.quality.clone().clamped();
        self.snow.clamp();
        self.atmosphere.clamp();
        if self.performance.battery_preset == PresetKind::Custom {
            self.performance.battery_preset = PresetKind::Low;
        }
    }
}
