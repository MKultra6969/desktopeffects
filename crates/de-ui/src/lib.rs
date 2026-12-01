//! Native settings UI powered by `iced` (launched on demand via `--settings`).
//! Communicates with the background `desktopeffects` daemon over the local IPC socket
//! for live parameter updates, open-window picking, and real-time FPS telemetry.

use std::collections::{BTreeSet, HashMap};
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
#[cfg(unix)]
use std::thread;
use std::time::Duration;

use de_core::config::{Config, FullscreenAction};
use de_core::icon::generate_snowflake_rgba;
#[cfg(unix)]
use de_core::ipc::{ipc_endpoint_path, read_message, write_message};
use de_core::ipc::{IpcRequest, IpcResponse};
use de_core::presets::{PresetKind, PresetTable};
use de_core::types::{GnomeExtensionStatus, MonitorInfo, PaceMode, RuntimeStatus, SceneMode};
use iced::border::Radius;
use iced::font::Weight;
use iced::theme::Palette;
use iced::widget::{
    button, column, container, pick_list, row, rule, scrollable, slider, space, text, text_input,
    toggler,
};
use iced::{
    Alignment, Background, Border, Color, Element, Font, Length, Padding, Shadow, Size,
    Subscription, Task, Theme, Vector, window,
};

// ---------- Palette ----------
// Neutral graphite greys, one muted steel accent used only for state (on / selected / focus).
const BG_WINDOW: Color = Color::from_rgb8(0x16, 0x17, 0x19);
const BG_SIDEBAR: Color = Color::from_rgb8(0x12, 0x13, 0x15);
const BG_GROUP: Color = Color::from_rgb8(0x1D, 0x1E, 0x21);
const BG_HOVER: Color = Color::from_rgb8(0x25, 0x27, 0x2A);
const BG_SELECTED: Color = Color::from_rgb8(0x2A, 0x2C, 0x30);
const BG_INPUT: Color = Color::from_rgb8(0x19, 0x1A, 0x1C);

const BORDER: Color = Color::from_rgb8(0x2A, 0x2C, 0x2F);
const BORDER_STRONG: Color = Color::from_rgb8(0x3B, 0x3E, 0x43);

const ACCENT: Color = Color::from_rgb8(0x8C, 0xA3, 0xBC);
const ACCENT_HOVER: Color = Color::from_rgb8(0xA0, 0xB4, 0xCA);
const ON_ACCENT: Color = Color::from_rgb8(0x13, 0x15, 0x18);

const STATUS_OK: Color = Color::from_rgb8(0x8F, 0xB3, 0x96);
const STATUS_WARN: Color = Color::from_rgb8(0xC8, 0xA8, 0x6B);
const STATUS_DANGER: Color = Color::from_rgb8(0xC4, 0x80, 0x78);

const TEXT_PRIMARY: Color = Color::from_rgb8(0xE7, 0xE7, 0xE5);
const TEXT_SECONDARY: Color = Color::from_rgb8(0xA4, 0xA6, 0xA9);
const TEXT_MUTED: Color = Color::from_rgb8(0x74, 0x77, 0x7B);

const SEMIBOLD: Font = Font {
    weight: Weight::Semibold,
    ..Font::DEFAULT
};

const NO_SHADOW: Shadow = Shadow {
    color: Color::TRANSPARENT,
    offset: Vector::ZERO,
    blur_radius: 0.0,
};

const RADIUS: f32 = 8.0;

fn build_theme() -> Theme {
    Theme::custom(
        "Graphite",
        Palette {
            background: BG_WINDOW,
            text: TEXT_PRIMARY,
            primary: ACCENT,
            success: STATUS_OK,
            warning: STATUS_WARN,
            danger: STATUS_DANGER,
        },
    )
}

// ---------- Styles ----------

fn group_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_GROUP)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: RADIUS.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn rail_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_INPUT)),
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 7.0.into(),
        },
        ..Default::default()
    }
}

fn nav_button_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active {
                BG_SELECTED
            } else if hovered {
                BG_HOVER
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active || hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
            border: Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

fn segment_button_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active {
                BG_SELECTED
            } else if hovered {
                BG_HOVER
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active || hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
            border: Border {
                color: if active { BORDER_STRONG } else { Color::TRANSPARENT },
                width: 1.0,
                radius: 5.0.into(),
            },
            ..Default::default()
        }
    }
}

/// Row inside a boxed list; `first`/`last` keep the hover fill inside the group's rounded corners.
fn list_button_style(first: bool, last: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let r = RADIUS - 1.0;
        button::Style {
            background: Some(Background::Color(if hovered {
                BG_HOVER
            } else {
                Color::TRANSPARENT
            })),
            text_color: TEXT_PRIMARY,
            border: Border {
                radius: Radius {
                    top_left: if first { r } else { 0.0 },
                    top_right: if first { r } else { 0.0 },
                    bottom_right: if last { r } else { 0.0 },
                    bottom_left: if last { r } else { 0.0 },
                },
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Secondary,
    Ghost,
}

fn action_button_style(kind: Kind) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let disabled = matches!(status, button::Status::Disabled);
        let (bg, fg, border) = match kind {
            Kind::Primary if disabled => (BG_HOVER, TEXT_MUTED, Color::TRANSPARENT),
            Kind::Primary => (
                if hovered { ACCENT_HOVER } else { ACCENT },
                ON_ACCENT,
                Color::TRANSPARENT,
            ),
            Kind::Secondary => (
                if hovered && !disabled { BG_SELECTED } else { BG_HOVER },
                if disabled { TEXT_MUTED } else { TEXT_PRIMARY },
                BORDER,
            ),
            Kind::Ghost => (
                if hovered && !disabled { BG_HOVER } else { Color::TRANSPARENT },
                if disabled {
                    TEXT_MUTED
                } else if hovered {
                    TEXT_PRIMARY
                } else {
                    TEXT_SECONDARY
                },
                Color::TRANSPARENT,
            ),
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg,
            border: Border {
                color: border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}

fn chip_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if hovered { BG_SELECTED } else { BG_HOVER })),
        text_color: if hovered { STATUS_DANGER } else { TEXT_PRIMARY },
        border: Border {
            color: BORDER,
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}

fn styled_slider(_theme: &Theme, status: slider::Status) -> slider::Style {
    let active = matches!(status, slider::Status::Hovered | slider::Status::Dragged);
    slider::Style {
        rail: slider::Rail {
            backgrounds: (
                Background::Color(if active { ACCENT_HOVER } else { ACCENT }),
                Background::Color(BORDER_STRONG),
            ),
            width: 3.0,
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle {
                radius: if active { 7.5 } else { 7.0 },
            },
            background: Background::Color(TEXT_PRIMARY),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}

fn styled_toggler(_theme: &Theme, status: toggler::Status) -> toggler::Style {
    let (is_on, hovered, disabled) = match status {
        toggler::Status::Active { is_toggled } => (is_toggled, false, false),
        toggler::Status::Hovered { is_toggled } => (is_toggled, true, false),
        toggler::Status::Disabled { is_toggled } => (is_toggled, false, true),
    };
    let track = match (disabled, is_on, hovered) {
        (true, _, _) => BG_HOVER,
        (false, true, true) => ACCENT_HOVER,
        (false, true, false) => ACCENT,
        (false, false, true) => Color::from_rgb8(0x47, 0x4A, 0x50),
        (false, false, false) => BORDER_STRONG,
    };
    toggler::Style {
        background: Background::Color(track),
        background_border_width: 0.0,
        background_border_color: Color::TRANSPARENT,
        foreground: Background::Color(if disabled { TEXT_MUTED } else { TEXT_PRIMARY }),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(TEXT_PRIMARY),
        border_radius: Some(999.0.into()),
        padding_ratio: 0.14,
    }
}

fn styled_text_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT,
        text_input::Status::Hovered => BORDER_STRONG,
        _ => BORDER,
    };
    text_input::Style {
        background: Background::Color(BG_INPUT),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 6.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: Color { a: 0.30, ..ACCENT },
    }
}

fn styled_pick_list(_theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let active = matches!(status, pick_list::Status::Hovered | pick_list::Status::Opened { .. });
    pick_list::Style {
        text_color: TEXT_PRIMARY,
        placeholder_color: TEXT_MUTED,
        handle_color: TEXT_SECONDARY,
        background: Background::Color(BG_INPUT),
        border: Border {
            color: if active { BORDER_STRONG } else { BORDER },
            width: 1.0,
            radius: 6.0.into(),
        },
    }
}

fn styled_menu(_theme: &Theme) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(BG_GROUP),
        border: Border {
            color: BORDER_STRONG,
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: TEXT_PRIMARY,
        selected_text_color: TEXT_PRIMARY,
        selected_background: Background::Color(BG_SELECTED),
        shadow: NO_SHADOW,
    }
}

fn styled_scrollable(_theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let is_hovered = matches!(
        status,
        scrollable::Status::Hovered { is_vertical_scrollbar_hovered: true, .. }
            | scrollable::Status::Dragged { is_vertical_scrollbar_dragged: true, .. }
    );
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(if is_hovered { BORDER_STRONG } else { BORDER }),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(BG_GROUP),
            border: Border {
                color: BORDER_STRONG,
                width: 1.0,
                radius: 999.0.into(),
            },
            shadow: NO_SHADOW,
            icon: TEXT_SECONDARY,
        },
    }
}

fn styled_rule(_theme: &Theme) -> rule::Style {
    rule::Style {
        color: BORDER,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

fn divider<'a>() -> Element<'a, Message> {
    rule::horizontal(1).style(styled_rule).into()
}

// ---------- Navigation & Messages ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    General,
    SnowPhysics,
    DriftsAndInput,
    Rain,
    Atmosphere,
    Performance,
}

#[derive(Debug, Clone)]
pub enum Message {
    SelectTab(Tab),
    PollDaemon,
    ApplyPreset(PresetKind),
    ResetToPreset,
    DiscardChanges,
    TogglePaused,
    BlowAway,
    SaveConfig,
    // Scene selection & mixing
    SceneSelected(SceneMode),
    MixToggled(bool),
    // Snowfall & wind
    IntensityChanged(f32),
    FlakeSizeChanged(f32),
    StyleMixChanged(f32),
    OpacityChanged(f32),
    WindStrengthChanged(f32),
    WindDirectionChanged(f32),
    GustinessChanged(f32),
    // Drifts & interaction
    AccumulationChanged(f32),
    MaxDriftChanged(f32),
    AvalancheChanged(f32),
    MeltRateChanged(f32),
    CursorRadiusChanged(f32),
    CursorForceChanged(f32),
    ShakeSensitivityChanged(f32),
    RoundedCornersToggled(bool),
    CornerRadiusChanged(f32),
    DriftSparklesToggled(bool),
    WallpaperShadowTintToggled(bool),
    // Rain & liquid glass
    RainIntensityChanged(f32),
    RainDropSizeChanged(f32),
    RainOpacityChanged(f32),
    RainWindSensitivityChanged(f32),
    RainGlassDropsToggled(bool),
    RainSplashesToggled(bool),
    RainCursorWiperToggled(bool),
    RainMistChanged(f32),
    // Atmosphere
    IciclesToggled(bool),
    IcicleLengthChanged(f32),
    FrostToggled(bool),
    FrostDensityChanged(f32),
    FogIntensityChanged(f32),
    TimeOfDayToggled(bool),
    // Performance & rules
    PaceModeSelected(PaceMode),
    ShowInScreenshotsToggled(bool),
    PauseOnScreenLockToggled(bool),
    FpsCapChanged(u32),
    FullscreenModeSelected(FullscreenChoice),
    FullscreenReduceFpsChanged(u32),
    BlacklistInputChanged(String),
    AddBlacklistEntry,
    RemoveBlacklistEntry(usize),
    WhitelistInputChanged(String),
    AddWhitelistEntry,
    RemoveWhitelistEntry(usize),
    FetchOpenWindows,
    AddWindowClassFromPicker(String),
    AddWindowClassToWhitelist(String),
    BatterySaverToggled(bool),
    BatteryPresetSelected(PresetKind),
    BatteryNotifyToggled(bool),
    MonitorToggled(String, bool),
    MonitorFpsCapChanged(String, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenChoice {
    Pause,
    ReduceFps,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PresetChoice(PresetKind);

impl std::fmt::Display for PresetChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.label())
    }
}

struct SettingsApp {
    tab: Tab,
    config: Config,
    status: RuntimeStatus,
    daemon_connected: bool,
    status_banner: String,
    blacklist_input: String,
    whitelist_input: String,
    open_window_classes: Vec<String>,
    dirty_unsaved: bool,
    focus_rx: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl SettingsApp {
    fn boot(focus_rx: Arc<Mutex<mpsc::Receiver<()>>>) -> (Self, Task<Message>) {
        let mut daemon_connected = false;
        let mut status = RuntimeStatus::default();
        let config = match send_daemon_request(IpcRequest::GetState) {
            Ok(IpcResponse::State { config, status: st }) => {
                daemon_connected = true;
                status = *st;
                *config
            }
            _ => Config::load_or_default().unwrap_or_default(),
        };

        let status_banner = "Изменений нет".to_string();

        let app = Self {
            tab: Tab::General,
            config,
            status,
            daemon_connected,
            status_banner,
            blacklist_input: String::new(),
            whitelist_input: String::new(),
            open_window_classes: Vec::new(),
            dirty_unsaved: false,
            focus_rx,
        };

        (app, Task::none())
    }

    fn theme(&self) -> Theme {
        build_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(Duration::from_millis(450)).map(|_| Message::PollDaemon)
    }

    fn push_live_config(&mut self, persist: bool) {
        self.config.validate();
        match send_daemon_request(IpcRequest::UpdateConfig {
            config: Box::new(self.config.clone()),
            persist,
        }) {
            Ok(IpcResponse::Ok) => {
                self.daemon_connected = true;
                if persist {
                    self.dirty_unsaved = false;
                    self.status_banner = "Сохранено".to_string();
                } else {
                    self.dirty_unsaved = true;
                    self.status_banner = "Изменения не сохранены".to_string();
                }
            }
            Ok(IpcResponse::Error(err)) => {
                self.status_banner = format!("Ошибка: {err}");
            }
            _ => {
                self.daemon_connected = false;
                if persist {
                    match self.config.save() {
                        Ok(_) => {
                            self.dirty_unsaved = false;
                            self.status_banner = "Сохранено в config.toml".to_string();
                        }
                        Err(err) => {
                            self.status_banner = format!("Не удалось сохранить: {err}");
                        }
                    }
                } else {
                    self.dirty_unsaved = true;
                    self.status_banner = "Изменения не сохранены".to_string();
                }
            }
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectTab(tab) => {
                self.tab = tab;
                if tab == Tab::Performance && self.open_window_classes.is_empty() {
                    return Task::done(Message::FetchOpenWindows);
                }
            }
            Message::PollDaemon => {
                let mut should_focus = false;
                if let Ok(rx) = self.focus_rx.lock() {
                    while rx.try_recv().is_ok() {
                        should_focus = true;
                    }
                }

                if let Ok(IpcResponse::State { config, status }) =
                    send_daemon_request(IpcRequest::GetState)
                {
                    self.daemon_connected = true;
                    self.status = *status;
                    if !self.dirty_unsaved {
                        self.config = *config;
                    }
                } else {
                    self.daemon_connected = false;
                }

                if should_focus {
                    return iced::window::oldest().then(|maybe_id| {
                        if let Some(id) = maybe_id {
                            iced::window::gain_focus(id)
                        } else {
                            Task::none()
                        }
                    });
                }
            }
            Message::ApplyPreset(preset) => {
                self.config.apply_preset(preset);
                self.push_live_config(true);
            }
            Message::ResetToPreset => {
                let target = if self.config.active_preset == PresetKind::Custom {
                    PresetKind::Mid
                } else {
                    self.config.active_preset
                };
                self.config.snow = Default::default();
                self.config.rain = Default::default();
                self.config.atmosphere = Default::default();
                self.config.apply_preset(target);
                self.push_live_config(true);
            }
            Message::DiscardChanges => {
                if let Ok(disk_cfg) = Config::load_or_default() {
                    self.config = disk_cfg;
                    self.dirty_unsaved = false;
                    self.push_live_config(true);
                    self.status_banner = "Изменения отменены".to_string();
                }
            }
            Message::TogglePaused => {
                if let Ok(IpcResponse::Ok) = send_daemon_request(IpcRequest::TogglePaused) {
                    self.status.paused = !self.status.paused;
                }
            }
            Message::BlowAway => {
                let _ = send_daemon_request(IpcRequest::BlowAway);
            }
            Message::SaveConfig => {
                self.push_live_config(true);
            }
            Message::SceneSelected(mode) => {
                self.config.scene.primary = mode;
                self.config.scene.secondary = mode.other();
                self.config.scene.mix_enabled = false;
                self.push_live_config(false);
            }
            Message::MixToggled(mix) => {
                self.config.scene.mix_enabled = mix;
                self.config.scene.secondary = self.config.scene.primary.other();
                self.push_live_config(false);
            }
            Message::IntensityChanged(v) => {
                self.config.snow.intensity = v;
                self.push_live_config(false);
            }
            Message::FlakeSizeChanged(v) => {
                self.config.snow.flake_size_px = v;
                self.push_live_config(false);
            }
            Message::StyleMixChanged(v) => {
                self.config.snow.style_mix = v;
                self.push_live_config(false);
            }
            Message::OpacityChanged(v) => {
                self.config.snow.opacity = v;
                self.push_live_config(false);
            }
            Message::WindStrengthChanged(v) => {
                self.config.snow.wind_strength = v;
                self.push_live_config(false);
            }
            Message::WindDirectionChanged(v) => {
                self.config.snow.wind_direction_deg = v;
                self.push_live_config(false);
            }
            Message::GustinessChanged(v) => {
                self.config.snow.gustiness = v;
                self.push_live_config(false);
            }
            Message::AccumulationChanged(v) => {
                self.config.snow.accumulation_rate = v;
                self.push_live_config(false);
            }
            Message::MaxDriftChanged(v) => {
                self.config.snow.max_drift_height_px = v;
                self.push_live_config(false);
            }
            Message::AvalancheChanged(v) => {
                self.config.snow.avalanche_rate = v;
                self.push_live_config(false);
            }
            Message::MeltRateChanged(v) => {
                self.config.snow.melt_rate = v;
                self.push_live_config(false);
            }
            Message::CursorRadiusChanged(v) => {
                self.config.snow.cursor_radius_px = v;
                self.push_live_config(false);
            }
            Message::CursorForceChanged(v) => {
                self.config.snow.cursor_force = v;
                self.push_live_config(false);
            }
            Message::ShakeSensitivityChanged(v) => {
                self.config.snow.window_shake_sensitivity = v;
                self.push_live_config(false);
            }
            Message::RoundedCornersToggled(v) => {
                self.config.snow.rounded_corners = v;
                self.push_live_config(false);
            }
            Message::CornerRadiusChanged(v) => {
                self.config.snow.corner_radius_px = v;
                self.push_live_config(false);
            }
            Message::DriftSparklesToggled(v) => {
                self.config.snow.drift_sparkles = v;
                self.push_live_config(false);
            }
            Message::WallpaperShadowTintToggled(v) => {
                self.config.snow.wallpaper_shadow_tint = v;
                self.push_live_config(false);
            }
            Message::RainIntensityChanged(v) => {
                self.config.rain.intensity = v;
                self.push_live_config(false);
            }
            Message::RainDropSizeChanged(v) => {
                self.config.rain.drop_size = v;
                self.push_live_config(false);
            }
            Message::RainOpacityChanged(v) => {
                self.config.rain.opacity = v;
                self.push_live_config(false);
            }
            Message::RainWindSensitivityChanged(v) => {
                self.config.rain.wind_sensitivity = v;
                self.push_live_config(false);
            }
            Message::RainGlassDropsToggled(v) => {
                self.config.rain.glass_drops_enabled = v;
                self.push_live_config(false);
            }
            Message::RainSplashesToggled(v) => {
                self.config.rain.splashes_enabled = v;
                self.push_live_config(false);
            }
            Message::RainCursorWiperToggled(v) => {
                self.config.rain.cursor_wiper_enabled = v;
                self.push_live_config(false);
            }
            Message::RainMistChanged(v) => {
                self.config.rain.mist_intensity = v;
                self.push_live_config(false);
            }
            Message::IciclesToggled(v) => {
                self.config.atmosphere.icicles_enabled = v;
                self.config.quality.icicles_enabled = v;
                if v && self.config.quality.icicles_detail_level == 0 {
                    self.config.quality.icicles_detail_level = 1;
                }
                self.push_live_config(false);
            }
            Message::IcicleLengthChanged(v) => {
                self.config.atmosphere.icicle_max_length_px = v;
                self.push_live_config(false);
            }
            Message::FrostToggled(v) => {
                self.config.atmosphere.frost_enabled = v;
                self.config.quality.frost_enabled = v;
                if v && self.config.quality.frost_detail_level == 0 {
                    self.config.quality.frost_detail_level = 1;
                }
                self.push_live_config(false);
            }
            Message::FrostDensityChanged(v) => {
                self.config.atmosphere.frost_density = v;
                self.push_live_config(false);
            }
            Message::FogIntensityChanged(v) => {
                self.config.atmosphere.fog_blizzard_intensity = v;
                if v > 0.01 && self.config.quality.fog_blizzard_level == 0 {
                    self.config.quality.fog_blizzard_level = 1;
                }
                self.push_live_config(false);
            }
            Message::TimeOfDayToggled(v) => {
                self.config.atmosphere.time_of_day_tint = v;
                self.config.quality.time_of_day_tint_enabled = v;
                self.push_live_config(false);
            }
            Message::PaceModeSelected(mode) => {
                self.config.performance.pace_mode = mode;
                self.push_live_config(false);
            }
            Message::ShowInScreenshotsToggled(v) => {
                self.config.performance.show_in_screenshots = v;
                self.push_live_config(false);
            }
            Message::PauseOnScreenLockToggled(v) => {
                self.config.performance.pause_on_screen_lock = v;
                self.push_live_config(false);
            }
            Message::FpsCapChanged(v) => {
                self.config.performance.fps_cap = v;
                self.push_live_config(false);
            }
            Message::FullscreenModeSelected(choice) => {
                let prev_reduce = match self.config.performance.fullscreen_action {
                    FullscreenAction::ReduceFps(fps) => fps,
                    _ => 15,
                };
                self.config.performance.fullscreen_action = match choice {
                    FullscreenChoice::Pause => FullscreenAction::Pause,
                    FullscreenChoice::ReduceFps => FullscreenAction::ReduceFps(prev_reduce),
                    FullscreenChoice::Ignore => FullscreenAction::Ignore,
                };
                self.push_live_config(false);
            }
            Message::FullscreenReduceFpsChanged(fps) => {
                self.config.performance.fullscreen_action = FullscreenAction::ReduceFps(fps.max(1));
                self.push_live_config(false);
            }
            Message::BlacklistInputChanged(val) => {
                self.blacklist_input = val;
            }
            Message::AddBlacklistEntry => {
                let trimmed = self.blacklist_input.trim().to_string();
                if !trimmed.is_empty()
                    && !self
                        .config
                        .performance
                        .fullscreen_blacklist
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(&trimmed))
                {
                    self.config.performance.fullscreen_blacklist.push(trimmed);
                    self.blacklist_input.clear();
                    self.push_live_config(false);
                }
            }
            Message::RemoveBlacklistEntry(idx) => {
                if idx < self.config.performance.fullscreen_blacklist.len() {
                    self.config.performance.fullscreen_blacklist.remove(idx);
                    self.push_live_config(false);
                }
            }
            Message::WhitelistInputChanged(val) => {
                self.whitelist_input = val;
            }
            Message::AddWhitelistEntry => {
                let trimmed = self.whitelist_input.trim().to_string();
                if !trimmed.is_empty()
                    && !self
                        .config
                        .performance
                        .fullscreen_whitelist
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(&trimmed))
                {
                    self.config.performance.fullscreen_whitelist.push(trimmed);
                    self.whitelist_input.clear();
                    self.push_live_config(false);
                }
            }
            Message::RemoveWhitelistEntry(idx) => {
                if idx < self.config.performance.fullscreen_whitelist.len() {
                    self.config.performance.fullscreen_whitelist.remove(idx);
                    self.push_live_config(false);
                }
            }
            Message::FetchOpenWindows => {
                if let Ok(IpcResponse::OpenWindows(windows)) =
                    send_daemon_request(IpcRequest::GetOpenWindows)
                {
                    let mut set = BTreeSet::new();
                    for w in windows {
                        if !w.is_desktop_or_panel && !w.app_class.trim().is_empty() {
                            set.insert(w.app_class);
                        }
                    }
                    self.open_window_classes = set.into_iter().collect();
                }
            }
            Message::AddWindowClassFromPicker(app_class) => {
                if !self
                    .config
                    .performance
                    .fullscreen_blacklist
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(&app_class))
                {
                    self.config.performance.fullscreen_blacklist.push(app_class);
                    self.push_live_config(false);
                }
            }
            Message::AddWindowClassToWhitelist(app_class) => {
                if !self
                    .config
                    .performance
                    .fullscreen_whitelist
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(&app_class))
                {
                    self.config.performance.fullscreen_whitelist.push(app_class);
                    self.push_live_config(false);
                }
            }
            Message::BatterySaverToggled(v) => {
                self.config.performance.battery_saver_enabled = v;
                self.push_live_config(false);
            }
            Message::BatteryPresetSelected(preset) => {
                self.config.performance.battery_preset = preset;
                self.push_live_config(false);
            }
            Message::BatteryNotifyToggled(v) => {
                self.config.performance.battery_notify = v;
                self.push_live_config(false);
            }
            Message::MonitorToggled(name, enabled) => {
                let entry = self.config.monitors.entry(name).or_default();
                entry.enabled = enabled;
                self.push_live_config(false);
            }
            Message::MonitorFpsCapChanged(name, cap) => {
                let entry = self.config.monitors.entry(name).or_default();
                entry.fps_cap_override = if cap == 0 { None } else { Some(cap) };
                self.push_live_config(false);
            }
        }
        Task::none()
    }


    fn view(&self) -> Element<'_, Message> {
        let (title, subtitle) = match self.tab {
            Tab::General => ("Обзор", "Режим эффекта, качество графики и состояние."),
            Tab::SnowPhysics => ("Снегопад", "Плотность, форма снежинок и ветер."),
            Tab::DriftsAndInput => (
                "Сугробы и курсор",
                "Как снег копится на окнах и реагирует на мышь.",
            ),
            Tab::Rain => ("Дождь", "Струи, капли на окнах и брызги."),
            Tab::Atmosphere => ("Атмосфера", "Сосульки, иней, дымка и освещение."),
            Tab::Performance => (
                "Производительность",
                "Частота кадров, правила для приложений, батарея и мониторы.",
            ),
        };
        let show_reset = matches!(
            self.tab,
            Tab::SnowPhysics | Tab::DriftsAndInput | Tab::Rain | Tab::Atmosphere
        );

        let mut header = row![
            column![
                text(title).size(22).font(SEMIBOLD).color(TEXT_PRIMARY),
                text(subtitle).size(13).color(TEXT_MUTED),
            ]
            .spacing(4)
            .width(Length::Fill),
        ]
        .align_y(Alignment::Center);
        if show_reset {
            header = header.push(btn(
                "Сбросить эффекты",
                Kind::Ghost,
                Some(Message::ResetToPreset),
            ));
        }

        let body = match self.tab {
            Tab::General => self.view_general(),
            Tab::SnowPhysics => self.view_snow_physics(),
            Tab::DriftsAndInput => self.view_drifts_and_input(),
            Tab::Rain => self.view_rain(),
            Tab::Atmosphere => self.view_atmosphere(),
            Tab::Performance => self.view_performance(),
        };

        let page = container(column![header, body].spacing(28).max_width(720.0))
            .center_x(Length::Fill)
            .padding(Padding {
                top: 28.0,
                right: 32.0,
                bottom: 40.0,
                left: 32.0,
            });

        let workspace = container(
            scrollable(page)
                .style(styled_scrollable)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_WINDOW)),
            text_color: Some(TEXT_PRIMARY),
            ..Default::default()
        });

        row![
            self.view_sidebar(),
            rule::vertical(1).style(styled_rule),
            workspace
        ]
        .height(Length::Fill)
        .into()
    }

    fn view_sidebar(&self) -> Element<'_, Message> {
        let online = self.daemon_connected;
        let (status_label, dot) = if !online {
            ("Демон не запущен".to_string(), TEXT_MUTED)
        } else if self.status.paused {
            ("На паузе".to_string(), STATUS_WARN)
        } else {
            (
                format!("Работает · {:.0} FPS", self.status.average_fps),
                STATUS_OK,
            )
        };

        let header = column![
            text("DesktopEffects").size(16).font(SEMIBOLD).color(TEXT_PRIMARY),
            row![
                text("●").size(10).color(dot),
                text(status_label).size(12).color(TEXT_SECONDARY),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(6);

        let nav = column![
            nav_item("Обзор", Tab::General, self.tab),
            nav_item("Снегопад", Tab::SnowPhysics, self.tab),
            nav_item("Сугробы и курсор", Tab::DriftsAndInput, self.tab),
            nav_item("Дождь", Tab::Rain, self.tab),
            nav_item("Атмосфера", Tab::Atmosphere, self.tab),
            nav_item("Производительность", Tab::Performance, self.tab),
        ]
        .spacing(2);

        let controls = column![
            full_width_btn(
                if self.status.paused { "Продолжить" } else { "Пауза" },
                Kind::Secondary,
                online.then_some(Message::TogglePaused),
            ),
            full_width_btn(
                "Порыв ветра",
                Kind::Ghost,
                online.then_some(Message::BlowAway),
            ),
        ]
        .spacing(6);

        let mut save_row = row![full_width_btn(
            "Сохранить",
            Kind::Primary,
            self.dirty_unsaved.then_some(Message::SaveConfig),
        )]
        .spacing(6);
        if self.dirty_unsaved {
            save_row = save_row.push(btn(
                "Отменить",
                Kind::Secondary,
                Some(Message::DiscardChanges),
            ));
        }

        let save = column![
            text(&self.status_banner).size(12).color(if self.dirty_unsaved {
                STATUS_WARN
            } else {
                TEXT_MUTED
            }),
            save_row,
        ]
        .spacing(8);

        container(
            column![
                header,
                nav,
                space::vertical(),
                controls,
                divider(),
                save,
            ]
            .spacing(20)
            .padding(16),
        )
        .width(Length::Fixed(220.0))
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_SIDEBAR)),
            text_color: Some(TEXT_PRIMARY),
            ..Default::default()
        })
        .into()
    }

    fn view_general(&self) -> Element<'_, Message> {
        let scene = &self.config.scene;
        let mode = segmented(vec![
            (
                "Снег",
                !scene.mix_enabled && scene.primary == SceneMode::Snow,
                Message::SceneSelected(SceneMode::Snow),
            ),
            (
                "Дождь",
                !scene.mix_enabled && scene.primary == SceneMode::Rain,
                Message::SceneSelected(SceneMode::Rain),
            ),
            ("Снег и дождь", scene.mix_enabled, Message::MixToggled(true)),
        ]);

        let table = PresetTable::builtin();
        let last = PresetKind::BUILTINS.len() - 1;
        let mut presets = column![];
        for (i, &preset) in PresetKind::BUILTINS.iter().enumerate() {
            if i > 0 {
                presets = presets.push(divider());
            }
            presets = presets.push(self.preset_row(preset, table, i == 0, i == last));
        }
        let mut quality = column![container(presets).style(group_style).width(Length::Fill)]
            .spacing(8);
        if self.config.active_preset == PresetKind::Custom {
            quality = quality.push(hint(
                "Сейчас используются свои настройки. Выберите профиль, чтобы вернуть готовые значения.",
            ));
        }

        let status_rows: Vec<Element<'_, Message>> = if !self.daemon_connected {
            vec![label_block(
                "Демон не запущен",
                "Настройки сохранятся в config.toml и применятся при следующем запуске.",
            )]
        } else {
            let mut rows = vec![value_row(
                "Окружение",
                self.status.backend.display_name().to_string(),
            )];
            let gnome = match &self.status.gnome_extension_status {
                GnomeExtensionStatus::NotApplicable => None,
                GnomeExtensionStatus::Active => Some("Активно".to_string()),
                GnomeExtensionStatus::NeedsRelogin => Some("Нужно перезайти в систему".to_string()),
                GnomeExtensionStatus::NotInstalled => Some("Не установлено".to_string()),
                GnomeExtensionStatus::Disabled => Some("Отключено".to_string()),
                GnomeExtensionStatus::Error(err) => Some(format!("Ошибка: {err}")),
            };
            if let Some(g) = gnome {
                rows.push(value_row("Расширение GNOME", g));
            }
            rows.push(value_row(
                "Питание",
                if self.status.on_battery { "Батарея" } else { "Сеть" }.to_string(),
            ));
            rows.push(value_row(
                "Пауза из-за полноэкранного окна",
                self.status
                    .fullscreen_paused_by
                    .clone()
                    .unwrap_or_else(|| "Нет".to_string()),
            ));
            rows
        };

        column![
            titled("Режим", mode),
            titled("Качество графики", quality),
            group("Состояние", status_rows),
        ]
        .spacing(28)
        .into()
    }

    fn preset_row<'a>(
        &'a self,
        preset: PresetKind,
        table: &'a PresetTable,
        first: bool,
        last: bool,
    ) -> Element<'a, Message> {
        let active = self.config.active_preset == preset;
        let q = table.get(preset);
        let about = match preset {
            PresetKind::Pentium => "Слабые компьютеры, 30 FPS",
            PresetKind::Low => "Ноутбуки и встроенная графика",
            PresetKind::Mid => "Баланс: иней и сосульки",
            PresetKind::High => "Мощные компьютеры, вьюга и оттенок",
            PresetKind::SuperMegaUltra => "Максимальное качество",
            PresetKind::Custom => "Свои настройки",
        };
        let specs = format!(
            "{} частиц · сетка {} px",
            format_thousands(q.max_particles_per_monitor),
            q.grid_cell_size_px
        );

        button(
            row![
                radio_mark(active),
                column![
                    text(preset.label())
                        .size(14)
                        .font(if active { SEMIBOLD } else { Font::DEFAULT })
                        .color(TEXT_PRIMARY),
                    text(about).size(12).color(TEXT_MUTED),
                ]
                .spacing(2)
                .width(Length::Fill),
                text(specs).size(12).color(TEXT_MUTED),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .on_press(Message::ApplyPreset(preset))
        .padding([10, 16])
        .width(Length::Fill)
        .style(list_button_style(first, last))
        .into()
    }

    fn view_snow_physics(&self) -> Element<'_, Message> {
        let s = &self.config.snow;
        let max = self.config.quality.max_particles_per_monitor as f32;
        let approx_particles = (max * s.intensity).round().clamp(0.0, max) as u32;
        let deg = s.wind_direction_deg;
        let near = |target: f32| {
            let d = (deg - target).rem_euclid(360.0);
            d.min(360.0 - d) < 12.0
        };

        column![
            group(
                "Снегопад",
                vec![
                    slider_row(
                        "Интенсивность",
                        format!(
                            "{:.2}× · ~{} частиц",
                            s.intensity,
                            format_thousands(approx_particles)
                        ),
                        0.0..=2.0,
                        s.intensity,
                        0.02,
                        Message::IntensityChanged,
                    ),
                    slider_row(
                        "Размер снежинок",
                        format!("{:.1} px", s.flake_size_px),
                        1.5..=18.0,
                        s.flake_size_px,
                        0.2,
                        Message::FlakeSizeChanged,
                    ),
                    slider_row(
                        "Непрозрачность",
                        format!("{:.0}%", s.opacity * 100.0),
                        0.0..=1.0,
                        s.opacity,
                        0.02,
                        Message::OpacityChanged,
                    ),
                    column![
                        slider_row(
                            "Форма снежинок",
                            format!("{:.0}%", s.style_mix * 100.0),
                            0.0..=1.0,
                            s.style_mix,
                            0.02,
                            Message::StyleMixChanged,
                        ),
                        scale_hints("Мягкие пятна", "Кристаллы"),
                    ]
                    .spacing(6)
                    .into(),
                ],
            ),
            group(
                "Ветер",
                vec![
                    slider_row(
                        "Сила",
                        format!("{:.0} px/с", s.wind_strength),
                        -150.0..=150.0,
                        s.wind_strength,
                        1.0,
                        Message::WindStrengthChanged,
                    ),
                    slider_row(
                        "Порывистость",
                        format!("{:.2}", s.gustiness),
                        0.0..=2.0,
                        s.gustiness,
                        0.05,
                        Message::GustinessChanged,
                    ),
                    column![
                        slider_row(
                            "Направление",
                            format!("{deg:.0}° · {}", wind_compass(deg)),
                            0.0..=360.0,
                            deg,
                            1.0,
                            Message::WindDirectionChanged,
                        ),
                        segmented(vec![
                            ("Влево", near(180.0), Message::WindDirectionChanged(180.0)),
                            ("Влево-вниз", near(135.0), Message::WindDirectionChanged(135.0)),
                            ("Вниз", near(90.0), Message::WindDirectionChanged(90.0)),
                            ("Вправо-вниз", near(45.0), Message::WindDirectionChanged(45.0)),
                            ("Вправо", near(0.0), Message::WindDirectionChanged(0.0)),
                        ]),
                    ]
                    .spacing(12)
                    .into(),
                ],
            ),
        ]
        .spacing(28)
        .into()
    }

    fn view_drifts_and_input(&self) -> Element<'_, Message> {
        let s = &self.config.snow;

        let mut look = vec![toggle_row(
            "Скруглённые углы окон",
            "Снег повторяет форму углов.",
            s.rounded_corners,
            Message::RoundedCornersToggled,
        )];
        if s.rounded_corners {
            look.push(slider_row(
                "Радиус скругления",
                format!("{:.0} px", s.corner_radius_px),
                0.0..=18.0,
                s.corner_radius_px,
                1.0,
                Message::CornerRadiusChanged,
            ));
        }
        look.push(toggle_row(
            "Блеск на сугробах",
            "Редкие искры на гребнях.",
            s.drift_sparkles,
            Message::DriftSparklesToggled,
        ));
        look.push(toggle_row(
            "Тени в цвет обоев",
            "Тени сугробов берут оттенок обоев.",
            s.wallpaper_shadow_tint,
            Message::WallpaperShadowTintToggled,
        ));

        column![
            group(
                "Сугробы",
                vec![
                    slider_row(
                        "Скорость накопления",
                        format!("{:.2}×", s.accumulation_rate),
                        0.0..=2.5,
                        s.accumulation_rate,
                        0.05,
                        Message::AccumulationChanged,
                    ),
                    slider_row(
                        "Максимальная высота",
                        format!("{:.0} px", s.max_drift_height_px),
                        0.0..=80.0,
                        s.max_drift_height_px,
                        1.0,
                        Message::MaxDriftChanged,
                    ),
                    slider_row(
                        "Осыпание с краёв",
                        format!("{:.2}", s.avalanche_rate),
                        0.0..=2.0,
                        s.avalanche_rate,
                        0.05,
                        Message::AvalancheChanged,
                    ),
                    slider_row(
                        "Таяние",
                        format!("{:.2}", s.melt_rate),
                        0.0..=1.5,
                        s.melt_rate,
                        0.02,
                        Message::MeltRateChanged,
                    ),
                ],
            ),
            group(
                "Курсор и окна",
                vec![
                    slider_row(
                        "Радиус действия курсора",
                        format!("{:.0} px", s.cursor_radius_px),
                        0.0..=250.0,
                        s.cursor_radius_px,
                        5.0,
                        Message::CursorRadiusChanged,
                    ),
                    slider_row(
                        "Сила курсора",
                        format!("{:.2}×", s.cursor_force),
                        0.0..=3.0,
                        s.cursor_force,
                        0.05,
                        Message::CursorForceChanged,
                    ),
                    slider_row(
                        "Стряхивание при перемещении окна",
                        format!("{:.2}×", s.window_shake_sensitivity),
                        0.0..=3.0,
                        s.window_shake_sensitivity,
                        0.05,
                        Message::ShakeSensitivityChanged,
                    ),
                ],
            ),
            group("Вид", look),
        ]
        .spacing(28)
        .into()
    }

    fn view_rain(&self) -> Element<'_, Message> {
        let r = &self.config.rain;
        let mut page = column![].spacing(28);

        if !self.config.scene.has_rain() {
            page = page.push(
                container(
                    row![
                        label_block("Дождь выключен", "Включите его, чтобы видеть изменения."),
                        btn(
                            "Включить",
                            Kind::Primary,
                            Some(Message::SceneSelected(SceneMode::Rain)),
                        ),
                        btn("Вместе со снегом", Kind::Secondary, Some(Message::MixToggled(true))),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .padding([12, 16])
                .style(group_style)
                .width(Length::Fill),
            );
        }

        page.push(group(
            "Дождь",
            vec![
                slider_row(
                    "Интенсивность",
                    format!("{:.2}×", r.intensity),
                    0.0..=2.5,
                    r.intensity,
                    0.05,
                    Message::RainIntensityChanged,
                ),
                slider_row(
                    "Размер капель",
                    format!("{:.2}×", r.drop_size),
                    0.5..=2.2,
                    r.drop_size,
                    0.05,
                    Message::RainDropSizeChanged,
                ),
                slider_row(
                    "Непрозрачность",
                    format!("{:.0}%", r.opacity * 100.0),
                    0.0..=1.0,
                    r.opacity,
                    0.02,
                    Message::RainOpacityChanged,
                ),
                slider_row(
                    "Снос ветром",
                    format!("{:.1}×", r.wind_sensitivity),
                    0.0..=5.0,
                    r.wind_sensitivity,
                    0.1,
                    Message::RainWindSensitivityChanged,
                ),
                slider_row(
                    "Дымка",
                    format!("{:.0}%", r.mist_intensity * 100.0),
                    0.0..=1.0,
                    r.mist_intensity,
                    0.02,
                    Message::RainMistChanged,
                ),
            ],
        ))
        .push(group(
            "Капли на окнах",
            vec![
                toggle_row(
                    "Капли на окнах",
                    "Стекают по окнам и сливаются друг с другом.",
                    r.glass_drops_enabled,
                    Message::RainGlassDropsToggled,
                ),
                toggle_row(
                    "Брызги",
                    "Капли отскакивают от краёв окон и низа экрана.",
                    r.splashes_enabled,
                    Message::RainSplashesToggled,
                ),
                toggle_row(
                    "Курсор стирает капли",
                    "Быстрое движение мыши сметает капли.",
                    r.cursor_wiper_enabled,
                    Message::RainCursorWiperToggled,
                ),
            ],
        ))
        .into()
    }

    fn view_atmosphere(&self) -> Element<'_, Message> {
        let a = &self.config.atmosphere;

        let mut icicles = vec![toggle_row(
            "Сосульки на окнах",
            "Ломаются при резком движении окна.",
            a.icicles_enabled,
            Message::IciclesToggled,
        )];
        if a.icicles_enabled {
            icicles.push(slider_row(
                "Максимальная длина",
                format!("{:.0} px", a.icicle_max_length_px),
                6.0..=110.0,
                a.icicle_max_length_px,
                1.0,
                Message::IcicleLengthChanged,
            ));
        }

        let mut frost = vec![toggle_row(
            "Иней по краям экрана",
            "",
            a.frost_enabled,
            Message::FrostToggled,
        )];
        if a.frost_enabled {
            frost.push(slider_row(
                "Плотность",
                format!("{:.0}%", a.frost_density * 100.0),
                0.0..=1.0,
                a.frost_density,
                0.02,
                Message::FrostDensityChanged,
            ));
        }

        column![
            group("Сосульки", icicles),
            group("Иней", frost),
            group(
                "Дымка и освещение",
                vec![
                    slider_row(
                        "Вьюга",
                        format!("{:.0}%", a.fog_blizzard_intensity * 100.0),
                        0.0..=1.0,
                        a.fog_blizzard_intensity,
                        0.02,
                        Message::FogIntensityChanged,
                    ),
                    toggle_row(
                        "Оттенок по времени суток",
                        "Теплее на рассвете и закате, холоднее ночью.",
                        a.time_of_day_tint,
                        Message::TimeOfDayToggled,
                    ),
                ],
            ),
        ]
        .spacing(28)
        .into()
    }

    fn view_performance(&self) -> Element<'_, Message> {
        let p = &self.config.performance;
        let fs_choice = match p.fullscreen_action {
            FullscreenAction::Pause => FullscreenChoice::Pause,
            FullscreenAction::ReduceFps(_) => FullscreenChoice::ReduceFps,
            FullscreenAction::Ignore => FullscreenChoice::Ignore,
        };

        let mut pace_hint = match p.pace_mode {
            PaceMode::Adaptive => "В покое 24–30 FPS, при движении — до частоты монитора.".to_string(),
            PaceMode::Fixed => "Всегда максимальная частота кадров.".to_string(),
        };
        if self.daemon_connected && !self.status.current_pace.is_empty() {
            pace_hint = format!("{pace_hint} Сейчас: {}.", self.status.current_pace);
        }

        let frame_rate: Vec<Element<'_, Message>> = vec![
            column![
                label_block("Режим", pace_hint),
                segmented(vec![
                    (
                        "Адаптивный",
                        p.pace_mode == PaceMode::Adaptive,
                        Message::PaceModeSelected(PaceMode::Adaptive),
                    ),
                    (
                        "Фиксированный",
                        p.pace_mode == PaceMode::Fixed,
                        Message::PaceModeSelected(PaceMode::Fixed),
                    ),
                ]),
            ]
            .spacing(10)
            .into(),
            slider_u32_row(
                "Ограничение FPS",
                if p.fps_cap == 0 {
                    "Нет".to_string()
                } else {
                    format!("{} FPS", p.fps_cap)
                },
                0..=165,
                p.fps_cap,
                Message::FpsCapChanged,
            ),
        ];

        let mut fullscreen: Vec<Element<'_, Message>> = vec![
            column![
                label_block("Когда приложение развёрнуто на весь экран", ""),
                segmented(vec![
                    (
                        "Пауза",
                        fs_choice == FullscreenChoice::Pause,
                        Message::FullscreenModeSelected(FullscreenChoice::Pause),
                    ),
                    (
                        "Снизить FPS",
                        fs_choice == FullscreenChoice::ReduceFps,
                        Message::FullscreenModeSelected(FullscreenChoice::ReduceFps),
                    ),
                    (
                        "Ничего не делать",
                        fs_choice == FullscreenChoice::Ignore,
                        Message::FullscreenModeSelected(FullscreenChoice::Ignore),
                    ),
                ]),
            ]
            .spacing(10)
            .into(),
        ];
        if let FullscreenAction::ReduceFps(fps) = p.fullscreen_action {
            fullscreen.push(slider_u32_row(
                "FPS в полноэкранном режиме",
                format!("{fps} FPS"),
                5..=60,
                fps,
                Message::FullscreenReduceFpsChanged,
            ));
        }
        fullscreen.push(list_editor(
            "Исключения",
            "Для этих приложений эффект не останавливается.",
            "Класс окна, например mpv",
            &self.blacklist_input,
            Message::BlacklistInputChanged,
            Message::AddBlacklistEntry,
            &p.fullscreen_blacklist,
            Message::RemoveBlacklistEntry,
        ));
        fullscreen.push(list_editor(
            "Всегда ставить на паузу",
            "Например, игры в окне без рамки, которые не считаются полноэкранными.",
            "Класс окна, например steam_app_1234",
            &self.whitelist_input,
            Message::WhitelistInputChanged,
            Message::AddWhitelistEntry,
            &p.fullscreen_whitelist,
            Message::RemoveWhitelistEntry,
        ));
        fullscreen.push(self.open_windows_picker());

        let mut battery = vec![toggle_row(
            "Экономить заряд",
            "На батарее переключаться на более лёгкий профиль.",
            p.battery_saver_enabled,
            Message::BatterySaverToggled,
        )];
        if p.battery_saver_enabled {
            let presets: Vec<PresetChoice> =
                PresetKind::BUILTINS.iter().copied().map(PresetChoice).collect();
            battery.push(control_row(
                "Профиль на батарее",
                "",
                pick_list(presets, Some(PresetChoice(p.battery_preset)), |c| {
                    Message::BatteryPresetSelected(c.0)
                })
                .style(styled_pick_list)
                .menu_style(styled_menu)
                .text_size(13)
                .padding([6, 12]),
            ));
            battery.push(toggle_row(
                "Уведомлять о переключении",
                "",
                p.battery_notify,
                Message::BatteryNotifyToggled,
            ));
        }

        column![
            group("Частота кадров", frame_rate),
            group("Полноэкранные приложения", fullscreen),
            group(
                "Система",
                vec![
                    toggle_row(
                        "Показывать на скриншотах и записи экрана",
                        "Работает в KWin и Windows.",
                        p.show_in_screenshots,
                        Message::ShowInScreenshotsToggled,
                    ),
                    toggle_row(
                        "Пауза при блокировке экрана",
                        "",
                        p.pause_on_screen_lock,
                        Message::PauseOnScreenLockToggled,
                    ),
                ],
            ),
            group("Батарея", battery),
            group("Мониторы", self.monitor_rows()),
        ]
        .spacing(28)
        .into()
    }

    fn open_windows_picker(&self) -> Element<'_, Message> {
        let mut col = column![
            row![
                label_block("Открытые окна", "Добавьте приложение в один из списков выше."),
                btn(
                    "Обновить",
                    Kind::Secondary,
                    self.daemon_connected.then_some(Message::FetchOpenWindows),
                ),
            ]
            .spacing(16)
            .align_y(Alignment::Center),
        ]
        .spacing(4);

        if self.open_window_classes.is_empty() {
            col = col.push(hint(if self.daemon_connected {
                "Список пуст."
            } else {
                "Доступно, когда демон запущен."
            }));
        }
        for class in &self.open_window_classes {
            col = col.push(
                row![
                    text(class).size(13).color(TEXT_PRIMARY).width(Length::Fill),
                    small_btn(
                        "В исключения",
                        Message::AddWindowClassFromPicker(class.clone()),
                    ),
                    small_btn(
                        "Всегда на паузе",
                        Message::AddWindowClassToWhitelist(class.clone()),
                    ),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            );
        }
        col.into()
    }

    fn monitor_rows(&self) -> Vec<Element<'_, Message>> {
        let info: HashMap<&str, &MonitorInfo> = self
            .status
            .active_monitors
            .iter()
            .map(|m| (m.name.as_str(), m))
            .collect();
        let mut names: BTreeSet<String> = self.config.monitors.keys().cloned().collect();
        names.extend(self.status.active_monitors.iter().map(|m| m.name.clone()));

        if names.is_empty() {
            return vec![hint("Список мониторов появится, когда демон запущен.")];
        }

        let mut rows = Vec::new();
        for name in names {
            let enabled = self.config.is_monitor_enabled(&name);
            let fps_override = self
                .config
                .monitors
                .get(&name)
                .and_then(|o| o.fps_cap_override)
                .unwrap_or(0);
            let mut about = info
                .get(name.as_str())
                .map(|m| format!("{}×{}, {:.0} Гц", m.width, m.height, m.refresh_hz))
                .unwrap_or_else(|| "Не подключён".to_string());
            if let Some((_, fps)) = self.status.per_monitor_fps.iter().find(|(n, _)| *n == name) {
                about = format!("{about} · сейчас {fps:.0} FPS");
            }

            let toggle_name = name.clone();
            let fps_name = name.clone();
            let mut col = column![toggle_row(
                name,
                about,
                enabled,
                move |v| Message::MonitorToggled(toggle_name.clone(), v),
            )]
            .spacing(12);
            if enabled {
                col = col.push(slider_u32_row(
                    "Ограничение FPS",
                    if fps_override == 0 {
                        "Как в общих настройках".to_string()
                    } else {
                        format!("{fps_override} FPS")
                    },
                    0..=165,
                    fps_override,
                    move |v| Message::MonitorFpsCapChanged(fps_name.clone(), v),
                ));
            }
            rows.push(col.into());
        }
        rows
    }
}

fn format_thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + 2);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn wind_compass(deg: f32) -> &'static str {
    let d = deg.rem_euclid(360.0);
    if !(22.5..337.5).contains(&d) {
        "вправо"
    } else if d < 67.5 {
        "вправо-вниз"
    } else if d < 112.5 {
        "вниз"
    } else if d < 157.5 {
        "влево-вниз"
    } else if d < 202.5 {
        "влево"
    } else if d < 247.5 {
        "влево-вверх"
    } else if d < 292.5 {
        "вверх"
    } else {
        "вправо-вверх"
    }
}

// ---------- Building blocks ----------

fn nav_item<'a>(label: &'a str, tab: Tab, current: Tab) -> Element<'a, Message> {
    button(text(label).size(14))
        .on_press(Message::SelectTab(tab))
        .padding([8, 12])
        .width(Length::Fill)
        .style(nav_button_style(tab == current))
        .into()
}

/// Drawn radio indicator; text glyphs (●/○) render at uneven widths across fonts.
fn radio_mark<'a>(active: bool) -> Element<'a, Message> {
    let dot = container(space::horizontal().width(6).height(6)).style(move |_| {
        container::Style {
            background: active.then_some(Background::Color(ON_ACCENT)),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    });
    container(dot)
        .center(16)
        .style(move |_| container::Style {
            background: active.then_some(Background::Color(ACCENT)),
            border: Border {
                color: if active { ACCENT } else { BORDER_STRONG },
                width: 1.5,
                radius: 999.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn btn<'a>(label: &'a str, kind: Kind, msg: Option<Message>) -> button::Button<'a, Message> {
    button(text(label).size(13))
        .on_press_maybe(msg)
        .padding([7, 14])
        .style(action_button_style(kind))
}

fn full_width_btn<'a>(label: &'a str, kind: Kind, msg: Option<Message>) -> Element<'a, Message> {
    button(text(label).size(13).width(Length::Fill).center())
        .on_press_maybe(msg)
        .padding([8, 12])
        .width(Length::Fill)
        .style(action_button_style(kind))
        .into()
}

fn small_btn<'a>(label: &'a str, msg: Message) -> Element<'a, Message> {
    button(text(label).size(12))
        .on_press(msg)
        .padding([4, 10])
        .style(action_button_style(Kind::Ghost))
        .into()
}

fn segmented<'a>(items: Vec<(&'a str, bool, Message)>) -> Element<'a, Message> {
    let mut r = row![].spacing(2);
    for (label, active, msg) in items {
        r = r.push(
            button(text(label).size(13).width(Length::Fill).center())
                .on_press(msg)
                .padding([6, 10])
                .width(Length::Fill)
                .style(segment_button_style(active)),
        );
    }
    container(r)
        .padding(3)
        .style(rail_style)
        .width(Length::Fill)
        .into()
}

fn titled<'a>(title: &'a str, body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![
        text(title).size(13).font(SEMIBOLD).color(TEXT_SECONDARY),
        body.into(),
    ]
    .spacing(8)
    .into()
}

/// A titled boxed list: one setting per row, rows split by hairlines.
fn group<'a>(title: &'a str, items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut list = column![];
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            list = list.push(divider());
        }
        list = list.push(container(item).padding([14, 16]).width(Length::Fill));
    }
    titled(
        title,
        container(list).style(group_style).width(Length::Fill),
    )
}

fn hint<'a>(content: &'a str) -> Element<'a, Message> {
    text(content).size(12).color(TEXT_MUTED).into()
}

fn label_block<'a>(label: impl Into<String>, hint: impl Into<String>) -> Element<'a, Message> {
    let hint = hint.into();
    let mut col = column![text(label.into()).size(14).color(TEXT_PRIMARY)]
        .spacing(2)
        .width(Length::Fill);
    if !hint.is_empty() {
        col = col.push(text(hint).size(12).color(TEXT_MUTED));
    }
    col.into()
}

fn control_row<'a>(
    label: impl Into<String>,
    hint: impl Into<String>,
    control: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    row![label_block(label, hint), control.into()]
        .spacing(16)
        .align_y(Alignment::Center)
        .into()
}

fn toggle_row<'a>(
    label: impl Into<String>,
    hint: impl Into<String>,
    value: bool,
    on_toggle: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    control_row(
        label,
        hint,
        toggler(value).on_toggle(on_toggle).style(styled_toggler),
    )
}

fn value_row<'a>(label: &'a str, value: String) -> Element<'a, Message> {
    row![
        text(label).size(14).color(TEXT_SECONDARY).width(Length::Fill),
        text(value).size(14).color(TEXT_PRIMARY),
    ]
    .spacing(16)
    .align_y(Alignment::Center)
    .into()
}

fn scale_hints<'a>(left: &'a str, right: &'a str) -> Element<'a, Message> {
    row![
        text(left).size(12).color(TEXT_MUTED),
        space::horizontal(),
        text(right).size(12).color(TEXT_MUTED),
    ]
    .into()
}

fn slider_row<'a>(
    label: &'a str,
    value_label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
) -> Element<'a, Message> {
    column![
        row![
            text(label).size(14).color(TEXT_PRIMARY).width(Length::Fill),
            text(value_label).size(13).color(TEXT_SECONDARY),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
        slider(range, value, on_change)
            .step(step)
            .style(styled_slider),
    ]
    .spacing(10)
    .into()
}

fn slider_u32_row<'a>(
    label: &'a str,
    value_label: String,
    range: std::ops::RangeInclusive<u32>,
    value: u32,
    on_change: impl Fn(u32) -> Message + 'a,
) -> Element<'a, Message> {
    slider_row(
        label,
        value_label,
        *range.start() as f32..=*range.end() as f32,
        value as f32,
        1.0,
        move |v| on_change(v.round() as u32),
    )
}

/// Text field + "Добавить" + removable chips for an app-class list.
#[allow(clippy::too_many_arguments)]
fn list_editor<'a>(
    label: &'a str,
    hint_text: &'a str,
    placeholder: &'a str,
    input: &'a str,
    on_input: fn(String) -> Message,
    on_add: Message,
    items: &'a [String],
    on_remove: fn(usize) -> Message,
) -> Element<'a, Message> {
    let can_add = !input.trim().is_empty();
    let mut col = column![
        label_block(label, hint_text),
        row![
            text_input(placeholder, input)
                .on_input(on_input)
                .on_submit(on_add.clone())
                .size(13)
                .padding([7, 10])
                .style(styled_text_input),
            btn("Добавить", Kind::Secondary, can_add.then_some(on_add)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    if !items.is_empty() {
        let mut chips = row![].spacing(6);
        for (idx, item) in items.iter().enumerate() {
            chips = chips.push(
                button(text(format!("{item}  ×")).size(12))
                    .on_press(on_remove(idx))
                    .padding([4, 10])
                    .style(chip_button_style),
            );
        }
        col = col.push(chips.wrap().vertical_spacing(6));
    }
    col.into()
}

/// Sends a single synchronous IPC request to the running background daemon.
#[cfg(unix)]
pub fn send_daemon_request(request: IpcRequest) -> Result<IpcResponse, String> {
    let path = ipc_endpoint_path();
    let mut stream = UnixStream::connect(&path).map_err(|e| format!("connect {path}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));

    write_message(&mut stream, &request).map_err(|e| format!("write IPC: {e}"))?;
    let mut reader = BufReader::new(stream);
    read_message::<_, IpcResponse>(&mut reader).map_err(|e| format!("read IPC: {e}"))
}

#[cfg(not(unix))]
pub fn send_daemon_request(_request: IpcRequest) -> Result<IpcResponse, String> {
    Err("Named Pipe IPC client not yet enabled on non-Unix OS".to_string())
}

#[cfg(unix)]
fn settings_socket_path() -> PathBuf {
    let base = PathBuf::from(ipc_endpoint_path());
    base.with_file_name("desktopeffects-settings.sock")
}

#[cfg(unix)]
fn try_focus_existing_settings() -> bool {
    let path = settings_socket_path();
    let Ok(mut stream) = UnixStream::connect(&path) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    stream.write_all(b"focus\n").is_ok()
}

#[cfg(not(unix))]
fn try_focus_existing_settings() -> bool {
    false
}

#[cfg(unix)]
struct SettingsSingleInstanceGuard {
    path: PathBuf,
    running: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl SettingsSingleInstanceGuard {
    fn start(focus_tx: mpsc::Sender<()>) -> Option<Self> {
        let path = settings_socket_path();
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path).ok()?;
        let _ = listener.set_nonblocking(true);

        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);

        let join = thread::Builder::new()
            .name("de-ui-focus-listener".to_string())
            .spawn(move || {
                while running_clone.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let mut reader = BufReader::new(stream);
                            let mut line = String::new();
                            if reader.read_line(&mut line).is_ok() && line.trim() == "focus" {
                                let _ = focus_tx.send(());
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(40));
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok()?;

        Some(Self {
            path,
            running,
            join: Some(join),
        })
    }
}

#[cfg(unix)]
impl Drop for SettingsSingleInstanceGuard {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(not(unix))]
struct SettingsSingleInstanceGuard;

#[cfg(not(unix))]
impl SettingsSingleInstanceGuard {
    fn start(_focus_tx: mpsc::Sender<()>) -> Option<Self> {
        Some(Self)
    }
}

/// Runs the native `iced` settings window (single-instance, live IPC with daemon).
pub fn run_settings_ui() -> anyhow::Result<()> {
    if try_focus_existing_settings() {
        tracing::info!("Existing settings window focused; exiting duplicate instance");
        return Ok(());
    }

    let (focus_tx, focus_rx) = mpsc::channel();
    let _single_instance = SettingsSingleInstanceGuard::start(focus_tx);
    let focus_rx = Arc::new(Mutex::new(focus_rx));
    let app_icon = window::icon::from_rgba(generate_snowflake_rgba(64), 64, 64).ok();
    #[cfg(target_os = "linux")]
    let platform_specific = window::settings::PlatformSpecific {
        application_id: "desktopeffects".to_string(),
        ..Default::default()
    };
    #[cfg(not(target_os = "linux"))]
    let platform_specific = Default::default();

    iced::application(
        move || SettingsApp::boot(Arc::clone(&focus_rx)),
        SettingsApp::update,
        SettingsApp::view,
    )
    .title("DesktopEffects — Настройки")
    .theme(SettingsApp::theme)
    .subscription(SettingsApp::subscription)
    .window(window::Settings {
        size: Size::new(1080.0, 760.0),
        min_size: Some(Size::new(820.0, 600.0)),
        icon: app_icon,
        platform_specific,
        ..Default::default()
    })
    .run()
    .map_err(|err| anyhow::anyhow!("iced UI error: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_app_updates_sliders_and_blacklist_cleanly() {
        let (_tx, rx) = mpsc::channel();
        let mut app = SettingsApp {
            tab: Tab::General,
            config: Config::default(),
            status: RuntimeStatus::default(),
            daemon_connected: false,
            status_banner: String::new(),
            blacklist_input: "  mpv  ".to_string(),
            whitelist_input: "  steam_app_1  ".to_string(),
            open_window_classes: vec![],
            dirty_unsaved: false,
            focus_rx: Arc::new(Mutex::new(rx)),
        };

        let _ = app.update(Message::IntensityChanged(1.65));
        assert!((app.config.snow.intensity - 1.65).abs() < 1e-4);
        assert!(app.dirty_unsaved);

        let _ = app.update(Message::SceneSelected(SceneMode::Rain));
        assert_eq!(app.config.scene.primary, SceneMode::Rain);
        assert!(app.config.scene.has_rain());

        let _ = app.update(Message::MixToggled(true));
        assert!(app.config.scene.has_snow());
        assert!(app.config.scene.has_rain());

        let _ = app.update(Message::AddWhitelistEntry);
        assert_eq!(app.config.performance.fullscreen_whitelist, vec!["steam_app_1"]);

        let _ = app.update(Message::OpacityChanged(0.55));
        assert!((app.config.snow.opacity - 0.55).abs() < 1e-4);

        let _ = app.update(Message::AddBlacklistEntry);
        assert_eq!(app.config.performance.fullscreen_blacklist, vec!["mpv"]);
        assert!(app.blacklist_input.is_empty());

        let _ = app.update(Message::MonitorToggled("DP-1".to_string(), false));
        assert!(!app.config.is_monitor_enabled("DP-1"));

        let _ = app.update(Message::MonitorFpsCapChanged("DP-1".to_string(), 75));
        assert_eq!(
            app.config
                .monitors
                .get("DP-1")
                .and_then(|o| o.fps_cap_override),
            Some(75)
        );
    }
}
