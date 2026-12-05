//! Persistent user configuration (`~/.config/desktopeffects/config.toml`).

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

use crate::presets::{PresetKind, PresetTable, SnowQualitySettings};
use crate::types::{
    ClickEffectStyle, CondensationZone, DesktopIceStyle, GarlandMode, GarlandPalette, Language,
    LiquidGlassMode, PaceMode, RainDropSurface, SceneMode, SnowShape, SnowStyle,
};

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
        source: Box<toml::de::Error>,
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
    pub snow_style: SnowStyle,
    pub snow_shape: SnowShape,
    pub live_weather: bool,
    pub snowballs_enabled: bool,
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
    /// Enables superellipse snowcap shaping on rounded window corners.
    pub rounded_corners: bool,
    /// Logical corner radius (px) for non-maximized windows (`0` = sharp rectangle).
    pub corner_radius_px: f32,
    /// Enables subtle shimmering crystal sparkles on snowdrifts.
    pub drift_sparkles: bool,
    /// Tints snowdrift base shadows using the wallpaper's lower-quarter color.
    pub wallpaper_shadow_tint: bool,
}

impl Default for SnowConfig {
    fn default() -> Self {
        Self {
            snow_style: SnowStyle::Classic,
            snow_shape: SnowShape::Classic,
            live_weather: true,
            snowballs_enabled: true,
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
            rounded_corners: true,
            corner_radius_px: if cfg!(target_os = "macos") { 16.0 } else { 6.0 },
            drift_sparkles: true,
            wallpaper_shadow_tint: true,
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
        self.corner_radius_px = self.corner_radius_px.clamp(0.0, 28.0);
    }
}

/// Rain streaks, ballistic splashes, and liquid-glass window droplet parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RainConfig {
    /// Falling-streak density only; window droplets use `glass_density`.
    pub intensity: f32,
    /// Droplet/streak size only.
    pub drop_size: f32,
    /// Alpha only; never changes the simulated or rendered size.
    pub opacity: f32,
    /// Rain's own wind magnitude (px/s), independent of the snow wind.
    pub wind_strength: f32,
    /// Rain's own wind direction in degrees (0 = right, 90 = down, 180 = left).
    pub wind_direction_deg: f32,
    /// Dynamic squall/gust intensity modulating falling rain waves (`0.0..=1.5`).
    pub gustiness: f32,
    /// Surface where rain droplets accumulate (`Windows`, `Screen`, or `Both`).
    pub drop_surface: RainDropSurface,
    /// Window droplet spawn rate and per-window cap multiplier.
    pub glass_density: f32,
    pub glass_drops_enabled: bool,
    pub splashes_enabled: bool,
    pub cursor_wiper_enabled: bool,
    pub mist_intensity: f32,
}

impl Default for RainConfig {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            drop_size: 1.0,
            opacity: 0.90,
            wind_strength: 170.0,
            wind_direction_deg: 55.0,
            gustiness: 0.35,
            drop_surface: RainDropSurface::Windows,
            glass_density: 1.0,
            glass_drops_enabled: true,
            splashes_enabled: true,
            cursor_wiper_enabled: true,
            mist_intensity: 0.22,
        }
    }
}

impl RainConfig {
    pub fn clamp(&mut self) {
        self.intensity = clamp_slider(self.intensity, 0.0, 2.5, Self::default().intensity);
        self.drop_size = clamp_slider(self.drop_size, 0.5, 2.5, Self::default().drop_size);
        self.opacity = clamp_slider(self.opacity, 0.0, 1.0, Self::default().opacity);
        self.wind_strength = clamp_slider(
            self.wind_strength,
            -300.0,
            300.0,
            Self::default().wind_strength,
        );
        self.wind_direction_deg = if self.wind_direction_deg.is_nan() {
            Self::default().wind_direction_deg
        } else {
            self.wind_direction_deg.rem_euclid(360.0)
        };
        self.gustiness = clamp_slider(self.gustiness, 0.0, 1.5, Self::default().gustiness);
        self.glass_density =
            clamp_slider(self.glass_density, 0.0, 2.0, Self::default().glass_density);
        self.mist_intensity =
            clamp_slider(self.mist_intensity, 0.0, 1.0, Self::default().mist_intensity);
    }
}

/// Interactive frosted glass condensation parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CondensationConfig {
    pub enabled: bool,
    pub zone: CondensationZone,
    pub density: f32,
    pub buildup_rate: f32,
    pub refog_rate: f32,
    pub wipe_radius_px: f32,
    pub drips_enabled: bool,
}

impl Default for CondensationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            zone: CondensationZone::Edges,
            density: 0.65,
            buildup_rate: 0.35,
            refog_rate: 0.15,
            wipe_radius_px: 34.0,
            drips_enabled: true,
        }
    }
}

impl CondensationConfig {
    pub fn clamp(&mut self) {
        self.density = clamp_slider(self.density, 0.0, 1.0, Self::default().density);
        self.buildup_rate =
            clamp_slider(self.buildup_rate, 0.05, 2.0, Self::default().buildup_rate);
        self.refog_rate = clamp_slider(self.refog_rate, 0.0, 1.0, Self::default().refog_rate);
        self.wipe_radius_px = clamp_slider(
            self.wipe_radius_px,
            12.0,
            90.0,
            Self::default().wipe_radius_px,
        );
    }
}

/// Liquid Glass refraction, Dual-Kawase blur, dispersion, and caustic optics settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiquidGlassConfig {
    pub backdrop_mode: LiquidGlassMode,
    pub refraction_strength: f32,
    pub blur_strength: f32,
    pub dispersion: f32,
    pub caustic_intensity: f32,
    pub live_capture_fps: u32,
}

impl Default for LiquidGlassConfig {
    fn default() -> Self {
        Self {
            backdrop_mode: LiquidGlassMode::Wallpaper,
            refraction_strength: 0.75,
            blur_strength: 0.65,
            dispersion: 0.35,
            caustic_intensity: 0.65,
            live_capture_fps: 20,
        }
    }
}

impl LiquidGlassConfig {
    pub fn clamp(&mut self) {
        self.refraction_strength = clamp_slider(
            self.refraction_strength,
            0.0,
            1.5,
            Self::default().refraction_strength,
        );
        self.blur_strength =
            clamp_slider(self.blur_strength, 0.0, 1.0, Self::default().blur_strength);
        self.dispersion = clamp_slider(self.dispersion, 0.0, 1.0, Self::default().dispersion);
        self.caustic_intensity = clamp_slider(
            self.caustic_intensity,
            0.0,
            1.0,
            Self::default().caustic_intensity,
        );
        self.live_capture_fps = self.live_capture_fps.clamp(5, 60);
    }
}

/// Active weather scene selection and optional dual-scene mixing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneConfig {
    pub primary: SceneMode,
    pub mix_enabled: bool,
    pub secondary: SceneMode,
}

impl Default for SceneConfig {
    fn default() -> Self {
        Self {
            primary: SceneMode::Snow,
            mix_enabled: false,
            secondary: SceneMode::Rain,
        }
    }
}

impl SceneConfig {
    /// Ensures `secondary` always complements `primary` so mix mode enables both weather effects.
    pub fn normalize(&mut self) {
        self.secondary = self.primary.other();
    }

    pub fn has_snow(&self) -> bool {
        self.primary == SceneMode::Snow || (self.mix_enabled && self.secondary == SceneMode::Snow)
    }

    pub fn has_rain(&self) -> bool {
        self.primary == SceneMode::Rain || (self.mix_enabled && self.secondary == SceneMode::Rain)
    }
}

/// Winter atmosphere overlays (icicles, screen-edge frost, blizzard haze, time-of-day tint).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AtmosphereConfig {
    pub icicles_enabled: bool,
    pub window_icicles_enabled: bool,
    pub icicle_drops_enabled: bool,
    pub icicle_max_length_px: f32,
    pub frost_enabled: bool,
    pub desktop_ice_enabled: bool,
    pub desktop_ice_style: DesktopIceStyle,
    pub desktop_ice_intensity: f32,
    pub desktop_ice_refreeze_rate: f32,
    pub desktop_ice_only_winter: bool,
    pub deep_corner_frost: bool,
    pub corner_frost_cursor_melt: bool,
    pub frost_density: f32,
    pub fog_blizzard_intensity: f32,
    pub time_of_day_tint: bool,
}

impl Default for AtmosphereConfig {
    fn default() -> Self {
        Self {
            icicles_enabled: true,
            window_icicles_enabled: true,
            icicle_drops_enabled: true,
            icicle_max_length_px: 38.0,
            frost_enabled: true,
            desktop_ice_enabled: true,
            desktop_ice_style: DesktopIceStyle::Crystalline,
            desktop_ice_intensity: 0.75,
            desktop_ice_refreeze_rate: 0.06,
            desktop_ice_only_winter: true,
            deep_corner_frost: false,
            corner_frost_cursor_melt: true,
            frost_density: 0.45,
            fog_blizzard_intensity: 0.25,
            time_of_day_tint: false,
        }
    }
}

impl AtmosphereConfig {
    pub fn clamp(&mut self) {
        self.icicle_max_length_px = clamp_slider(
            self.icicle_max_length_px,
            4.0,
            140.0,
            Self::default().icicle_max_length_px,
        );
        self.desktop_ice_intensity = clamp_slider(
            self.desktop_ice_intensity,
            0.0,
            1.0,
            Self::default().desktop_ice_intensity,
        );
        self.desktop_ice_refreeze_rate = clamp_slider(
            self.desktop_ice_refreeze_rate,
            0.0,
            0.5,
            Self::default().desktop_ice_refreeze_rate,
        );
        self.frost_density =
            clamp_slider(self.frost_density, 0.0, 1.0, Self::default().frost_density);
        self.fog_blizzard_intensity = clamp_slider(
            self.fog_blizzard_intensity,
            0.0,
            1.0,
            Self::default().fog_blizzard_intensity,
        );
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GarlandConfig {
    pub enabled: bool,
    pub palette: GarlandPalette,
    pub mode: GarlandMode,
    pub snow_on_wire: bool,
    pub opacity: f32,
}

impl Default for GarlandConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            palette: GarlandPalette::Classic,
            mode: GarlandMode::Twinkle,
            snow_on_wire: true,
            opacity: 1.0,
        }
    }
}

impl GarlandConfig {
    pub fn clamp(&mut self) {
        self.opacity = clamp_slider(self.opacity, 0.0, 1.0, Self::default().opacity);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClickEffectsConfig {
    pub enabled: bool,
    pub style: ClickEffectStyle,
    pub scale: f32,
}

impl Default for ClickEffectsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            style: ClickEffectStyle::Fireworks,
            scale: 1.0,
        }
    }
}

impl ClickEffectsConfig {
    pub fn clamp(&mut self) {
        self.scale = clamp_slider(self.scale, 0.4, 2.0, Self::default().scale);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub enabled: bool,
    pub volume: f32,
    /// Specific CPAL output device name; `None` uses the system default.
    pub device: Option<String>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            volume: 0.85,
            device: None,
        }
    }
}

impl AudioConfig {
    pub fn clamp(&mut self) {
        self.volume = clamp_slider(self.volume, 0.0, 1.0, Self::default().volume);
        if let Some(name) = self.device.take() {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                self.device = Some(trimmed.to_string());
            }
        }
    }
}

fn clamp_slider(value: f32, min: f32, max: f32, default: f32) -> f32 {
    if value.is_nan() {
        default
    } else {
        value.clamp(min, max)
    }
}

/// Performance, fullscreen rules, privacy, and battery saver settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceConfig {
    /// `0` means automatic (native monitor refresh or preset target).
    pub fps_cap: u32,
    pub pace_mode: PaceMode,
    pub show_in_screenshots: bool,
    pub pause_on_screen_lock: bool,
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
            pace_mode: PaceMode::Adaptive,
            show_in_screenshots: false,
            pause_on_screen_lock: true,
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

/// Automatic update checking and installation preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// When enabled, the daemon periodically checks GitHub Releases and installs updates automatically.
    pub auto_update: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self { auto_update: true }
    }
}

/// Top-level `desktopeffects` configuration stored in TOML.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub language: Language,
    pub active_preset: PresetKind,
    pub scene: SceneConfig,
    pub quality: SnowQualitySettings,
    pub snow: SnowConfig,
    pub rain: RainConfig,
    pub condensation: CondensationConfig,
    pub liquid_glass: LiquidGlassConfig,
    pub atmosphere: AtmosphereConfig,
    pub garland: GarlandConfig,
    pub click_effects: ClickEffectsConfig,
    pub audio: AudioConfig,
    pub performance: PerformanceConfig,
    pub updates: UpdateConfig,
    pub monitors: BTreeMap<String, MonitorOverride>,
}

impl Default for Config {
    fn default() -> Self {
        let mut cfg = Self {
            language: Language::default(),
            active_preset: PresetKind::Mid,
            scene: SceneConfig::default(),
            quality: SnowQualitySettings::default(),
            snow: SnowConfig::default(),
            rain: RainConfig::default(),
            condensation: CondensationConfig::default(),
            liquid_glass: LiquidGlassConfig::default(),
            atmosphere: AtmosphereConfig::default(),
            garland: GarlandConfig::default(),
            click_effects: ClickEffectsConfig::default(),
            audio: AudioConfig::default(),
            performance: PerformanceConfig::default(),
            updates: UpdateConfig::default(),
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
            source: Box::new(source),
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
        self.atmosphere.window_icicles_enabled = quality.icicles_enabled;
        self.atmosphere.icicle_drops_enabled = quality.icicles_enabled;
        self.atmosphere.frost_enabled = quality.frost_enabled;
        self.atmosphere.desktop_ice_enabled =
            preset != PresetKind::Pentium && quality.frost_enabled;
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
        self.scene.normalize();
        self.quality = self.quality.clone().clamped();
        self.snow.clamp();
        self.rain.clamp();
        self.condensation.clamp();
        self.liquid_glass.clamp();
        self.atmosphere.clamp();
        self.garland.clamp();
        self.click_effects.clamp();
        self.audio.clamp();
        if self.performance.battery_preset == PresetKind::Custom {
            self.performance.battery_preset = PresetKind::Low;
        }
    }
}
