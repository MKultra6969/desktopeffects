//! Graphics and simulation quality presets loaded from `config/default_presets.toml`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::LazyLock;

const DEFAULT_PRESETS_TOML: &str = include_str!("../../../config/default_presets.toml");

/// Named graphics presets matching the architecture plan (`Pentium` .. `SUPERMEGAULTRA`) plus `Custom`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PresetKind {
    Pentium,
    Low,
    #[default]
    Mid,
    High,
    #[serde(rename = "SUPERMEGAULTRA", alias = "SuperMegaUltra")]
    SuperMegaUltra,
    Custom,
}

impl PresetKind {
    /// Ordered list of built-in selectable presets (excluding `Custom`).
    pub const BUILTINS: [PresetKind; 5] = [
        PresetKind::Pentium,
        PresetKind::Low,
        PresetKind::Mid,
        PresetKind::High,
        PresetKind::SuperMegaUltra,
    ];

    /// Display label used in the UI, tray menu, and TOML preset table.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pentium => "Pentium",
            Self::Low => "Low",
            Self::Mid => "Mid",
            Self::High => "High",
            Self::SuperMegaUltra => "SUPERMEGAULTRA",
            Self::Custom => "Custom",
        }
    }
}

/// Snow drift surface smoothing mode across quality tiers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DriftSmoothing {
    Nearest,
    Bilinear,
    #[default]
    SmoothSdf,
    SmoothSpecular,
    SubpixelRim,
}

/// GPU/simulation budget and feature flags controlled by a preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnowQualitySettings {
    /// Target maximum FPS (`0` means native monitor refresh rate / uncapped).
    pub target_max_fps: u32,
    pub max_particles_per_monitor: u32,
    pub grid_cell_size_px: u32,
    pub depth_layers: u32,
    pub wind_turbulence_octaves: u32,
    pub wind_gusts_enabled: bool,
    pub icicles_enabled: bool,
    pub icicles_detail_level: u32,
    pub frost_enabled: bool,
    pub frost_detail_level: u32,
    pub fog_blizzard_level: u32,
    pub time_of_day_tint_enabled: bool,
    pub drift_smoothing: DriftSmoothing,
    #[serde(default = "default_glass_field_scale_div")]
    pub glass_field_scale_div: u32,
    #[serde(default = "default_blur_pyramid_levels")]
    pub blur_pyramid_levels: u32,
}

fn default_glass_field_scale_div() -> u32 {
    2
}

fn default_blur_pyramid_levels() -> u32 {
    3
}

impl Default for SnowQualitySettings {
    fn default() -> Self {
        PresetTable::builtin().get(PresetKind::Mid).clone()
    }
}

impl SnowQualitySettings {
    /// Clamps quality fields into valid simulation bounds.
    pub fn clamped(mut self) -> Self {
        self.max_particles_per_monitor = self.max_particles_per_monitor.clamp(100, 500_000);
        self.grid_cell_size_px = self.grid_cell_size_px.clamp(1, 16);
        self.depth_layers = self.depth_layers.clamp(1, 5);
        self.wind_turbulence_octaves = self.wind_turbulence_octaves.min(4);
        self.icicles_detail_level = self.icicles_detail_level.min(3);
        self.frost_detail_level = self.frost_detail_level.min(3);
        self.fog_blizzard_level = self.fog_blizzard_level.min(3);
        self.glass_field_scale_div = self.glass_field_scale_div.clamp(1, 4);
        self.blur_pyramid_levels = self.blur_pyramid_levels.min(4);
        self
    }
}

/// Parsed preset table loaded from `config/default_presets.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetTable {
    presets: BTreeMap<PresetKind, SnowQualitySettings>,
}

static BUILTIN_PRESETS: LazyLock<PresetTable> = LazyLock::new(|| {
    PresetTable::from_toml_str(DEFAULT_PRESETS_TOML)
        .expect("embedded config/default_presets.toml must be valid")
});

impl PresetTable {
    /// Parses a preset table from a TOML string and validates that all 5 built-in presets exist.
    pub fn from_toml_str(raw: &str) -> Result<Self, toml::de::Error> {
        let mut table: Self = toml::from_str(raw)?;
        for kind in PresetKind::BUILTINS {
            assert!(
                table.presets.contains_key(&kind),
                "missing preset {:?} in preset table",
                kind
            );
        }
        for settings in table.presets.values_mut() {
            *settings = settings.clone().clamped();
        }
        Ok(table)
    }

    /// Returns the embedded built-in preset table.
    pub fn builtin() -> &'static Self {
        &BUILTIN_PRESETS
    }

    /// Returns quality settings for `kind`, falling back to `Mid` when `Custom` is requested.
    pub fn get(&self, kind: PresetKind) -> &SnowQualitySettings {
        let lookup = match kind {
            PresetKind::Custom => PresetKind::Mid,
            other => other,
        };
        self.presets
            .get(&lookup)
            .expect("all built-in presets are guaranteed to exist")
    }
}
