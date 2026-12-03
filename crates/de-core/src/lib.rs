//! Core data models, configuration, graphics presets, math utilities, and local IPC protocol.

pub mod config;
pub mod icon;
pub mod ipc;
pub mod math;
pub mod policy;
pub mod presets;
pub mod types;
pub mod update;

pub use config::{
    AtmosphereConfig, AudioConfig, ClickEffectsConfig, CondensationConfig, Config, ConfigError,
    FullscreenAction, GarlandConfig, LiquidGlassConfig, MonitorOverride, PerformanceConfig,
    RainConfig, SceneConfig, SnowConfig, UpdateConfig,
};
pub use ipc::{IpcError, IpcRequest, IpcResponse, ipc_endpoint_path};
pub use policy::{
    BatteryTransition, EffectiveExecutionPolicy, RuntimePolicyController, find_fullscreen_trigger,
    is_own_overlay_class, topmost_window_at, update_cursor_velocity, visible_top_edge_segments,
};
pub use presets::{DriftSmoothing, PresetKind, PresetTable, SnowQualitySettings};
pub use types::{
    BackdropImage, BackdropStatus, ClickEffectStyle, CondensationZone, CursorState,
    DesktopIceStyle, GarlandMode, GarlandPalette, GnomeExtensionStatus, LiquidGlassMode,
    MonitorInfo, PaceMode, RainDropSurface, RuntimeStatus, SceneMode, SessionBackend, SnowShape,
    SnowStyle, SoundEvent, SoundEventKind, UpdateStatus, WindowRect,
};
pub use update::{
    InstallStage, ReleaseAsset, UpdateError, UpdateInfo, can_self_update, check_latest_release,
    cleanup_stale_update_backup, current_version, download_and_install_update,
};
