//! Native settings UI powered by `iced` (launched on demand via `--settings`).
//! Communicates with the background `desktopeffects` daemon over local IPC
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
use iced::theme::Palette;
use iced::widget::{
    button, checkbox, column, container, pick_list, progress_bar, row, rule, scrollable, slider,
    space, text, text_input, toggler,
};
use iced::{
    Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Size, Subscription,
    Task, Theme, Vector, window,
};

// ---------- Quiet Frost palette ----------
// Restrained graphite surfaces, soft contrast and one muted mineral accent.
const BG_WINDOW: Color = Color::from_rgb(0.051, 0.067, 0.075); // #0D1113
const BG_SIDEBAR: Color = Color::from_rgb(0.039, 0.055, 0.063); // #0A0E10
const BG_SURFACE: Color = Color::from_rgb(0.071, 0.098, 0.110); // #12191C
const BG_CARD: Color = Color::from_rgb(0.090, 0.129, 0.145); // #172125
const BG_CARD_HOVER: Color = Color::from_rgb(0.110, 0.165, 0.180); // #1C2A2E
const BG_CARD_ACTIVE: Color = Color::from_rgb(0.106, 0.176, 0.169); // #1B2D2B
const BG_INPUT: Color = Color::from_rgb(0.063, 0.090, 0.098); // #101719
const BG_CHIP: Color = Color::from_rgb(0.106, 0.153, 0.157); // #1B2728

const BORDER_HAIRLINE: Color = Color::from_rgb(0.125, 0.173, 0.184); // #202C2F
const BORDER_SUBTLE: Color = Color::from_rgb(0.165, 0.224, 0.231); // #2A393B
const BORDER_ACCENT: Color = Color::from_rgb(0.365, 0.608, 0.557); // #5D9B8E

const ACCENT_ICE: Color = Color::from_rgb(0.494, 0.741, 0.690); // #7EBDB0
const ACCENT_ICE_HOVER: Color = Color::from_rgb(0.604, 0.820, 0.773); // #9AD1C5
const ACCENT_ICE_TEXT: Color = Color::from_rgb(0.055, 0.094, 0.090); // #0E1817

const STATUS_OK: Color = Color::from_rgb(0.510, 0.757, 0.635); // #82C1A2
const STATUS_WARN: Color = Color::from_rgb(0.835, 0.690, 0.420); // #D5B06B
const STATUS_DANGER: Color = Color::from_rgb(0.820, 0.486, 0.463); // #D17C76

const TEXT_PRIMARY: Color = Color::from_rgb(0.914, 0.937, 0.925); // #E9EFEC
const TEXT_SECONDARY: Color = Color::from_rgb(0.643, 0.702, 0.678); // #A4B3AD
const TEXT_MUTED: Color = Color::from_rgb(0.443, 0.510, 0.482); // #71827B

const NO_SHADOW: Shadow = Shadow {
    color: Color::TRANSPARENT,
    offset: Vector::ZERO,
    blur_radius: 0.0,
};

fn build_theme() -> Theme {
    Theme::custom(
        "Quiet Frost",
        Palette {
            background: BG_WINDOW,
            text: TEXT_PRIMARY,
            primary: ACCENT_ICE,
            success: STATUS_OK,
            warning: STATUS_WARN,
            danger: STATUS_DANGER,
        },
    )
}

// ---------- Component Styles ----------

fn sidebar_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SIDEBAR)),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 0.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn surface_box_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SURFACE)),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 11.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn card_box_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_CARD)),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 8.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn recessed_box_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_INPUT)),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 8.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn chip_box_style(tint: Color) -> impl Fn(&Theme) -> container::Style {
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(Color::from_rgba(
            tint.r, tint.g, tint.b, 0.10,
        ))),
        border: Border {
            color: Color::from_rgba(tint.r, tint.g, tint.b, 0.24),
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: Some(tint),
        ..Default::default()
    }
}

fn value_pill_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_CHIP)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 5.0.into(),
        },
        text_color: Some(ACCENT_ICE_HOVER),
        ..Default::default()
    }
}

fn segmented_rail_style(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_INPUT)),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

fn nav_button_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active {
                BG_CARD_ACTIVE
            } else if hovered {
                BG_CARD
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active {
                ACCENT_ICE_HOVER
            } else if hovered {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            },
            border: Border {
                color: if active { BORDER_HAIRLINE } else { Color::TRANSPARENT },
                width: 1.0,
                radius: 7.0.into(),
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
                ACCENT_ICE
            } else if hovered {
                BG_CARD_HOVER
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active {
                ACCENT_ICE_TEXT
            } else if hovered {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            },
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}

fn preset_card_button_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active {
                BG_CARD_ACTIVE
            } else if hovered {
                BG_CARD_HOVER
            } else {
                BG_CARD
            })),
            text_color: TEXT_PRIMARY,
            border: Border {
                color: if active { BORDER_ACCENT } else { BORDER_HAIRLINE },
                width: 1.0,
                radius: 9.0.into(),
            },
            ..Default::default()
        }
    }
}

fn action_button_style(primary: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        if primary {
            button::Style {
                background: Some(Background::Color(if hovered {
                    ACCENT_ICE_HOVER
                } else {
                    ACCENT_ICE
                })),
                text_color: ACCENT_ICE_TEXT,
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 7.0.into(),
                },
                ..Default::default()
            }
        } else {
            button::Style {
                background: Some(Background::Color(if hovered { BG_CARD_HOVER } else { BG_CARD })),
                text_color: TEXT_PRIMARY,
                border: Border {
                    color: BORDER_HAIRLINE,
                    width: 1.0,
                    radius: 7.0.into(),
                },
                ..Default::default()
            }
        }
    }
}

fn chip_button_style(danger_hover: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let tint = if danger_hover && hovered { STATUS_DANGER } else { ACCENT_ICE };
        button::Style {
            background: Some(Background::Color(if hovered {
                Color::from_rgba(tint.r, tint.g, tint.b, 0.12)
            } else {
                BG_CARD
            })),
            text_color: if danger_hover && hovered {
                STATUS_DANGER
            } else if hovered {
                ACCENT_ICE_HOVER
            } else {
                TEXT_SECONDARY
            },
            border: Border {
                color: if hovered { Color::from_rgba(tint.r, tint.g, tint.b, 0.30) } else { BORDER_HAIRLINE },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}

fn styled_slider(_theme: &Theme, status: slider::Status) -> slider::Style {
    let active = matches!(status, slider::Status::Hovered | slider::Status::Dragged);
    slider::Style {
        rail: slider::Rail {
            backgrounds: (
                Background::Color(if active { ACCENT_ICE_HOVER } else { ACCENT_ICE }),
                Background::Color(Color::from_rgb(0.165, 0.220, 0.220)),
            ),
            width: 4.0,
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: 6.0 },
            background: Background::Color(TEXT_PRIMARY),
            border_width: 2.0,
            border_color: if active { ACCENT_ICE_HOVER } else { ACCENT_ICE },
        },
    }
}

fn styled_toggler(_theme: &Theme, status: toggler::Status) -> toggler::Style {
    let (is_on, hovered, disabled) = match status {
        toggler::Status::Active { is_toggled } => (is_toggled, false, false),
        toggler::Status::Hovered { is_toggled } => (is_toggled, true, false),
        toggler::Status::Disabled { is_toggled } => (is_toggled, false, true),
    };
    let track = if disabled {
        BORDER_HAIRLINE
    } else if is_on {
        if hovered { ACCENT_ICE_HOVER } else { ACCENT_ICE }
    } else if hovered {
        Color::from_rgb(0.220, 0.290, 0.290)
    } else {
        Color::from_rgb(0.165, 0.220, 0.220)
    };
    toggler::Style {
        background: Background::Color(track),
        background_border_width: 1.0,
        background_border_color: if is_on { ACCENT_ICE } else { BORDER_SUBTLE },
        foreground: Background::Color(if disabled { TEXT_MUTED } else if is_on { ACCENT_ICE_TEXT } else { TEXT_SECONDARY }),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(TEXT_PRIMARY),
        border_radius: Some(999.0.into()),
        padding_ratio: 0.16,
    }
}

fn styled_checkbox(_theme: &Theme, status: checkbox::Status) -> checkbox::Style {
    let (checked, hovered) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true),
        checkbox::Status::Disabled { is_checked } => (is_checked, false),
    };
    checkbox::Style {
        background: Background::Color(if checked {
            ACCENT_ICE
        } else if hovered {
            BG_CARD_HOVER
        } else {
            BG_INPUT
        }),
        icon_color: ACCENT_ICE_TEXT,
        border: Border {
            color: if checked || hovered { BORDER_ACCENT } else { BORDER_SUBTLE },
            width: 1.0,
            radius: 5.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
    }
}

fn styled_text_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => BORDER_ACCENT,
        text_input::Status::Hovered => BORDER_SUBTLE,
        _ => BORDER_HAIRLINE,
    };
    text_input::Style {
        background: Background::Color(BG_INPUT),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 7.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: Color::from_rgba(0.494, 0.741, 0.690, 0.24),
    }
}

fn styled_pick_list(_theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let active = matches!(status, pick_list::Status::Hovered | pick_list::Status::Opened { .. });
    pick_list::Style {
        text_color: TEXT_PRIMARY,
        placeholder_color: TEXT_MUTED,
        handle_color: if active { ACCENT_ICE_HOVER } else { TEXT_SECONDARY },
        background: Background::Color(BG_INPUT),
        border: Border {
            color: if active { BORDER_ACCENT } else { BORDER_HAIRLINE },
            width: 1.0,
            radius: 7.0.into(),
        },
    }
}

fn styled_menu(_theme: &Theme) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(BG_SURFACE),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 8.0.into(),
        },
        text_color: TEXT_PRIMARY,
        selected_text_color: ACCENT_ICE_TEXT,
        selected_background: Background::Color(ACCENT_ICE),
        shadow: NO_SHADOW,
    }
}

fn styled_scrollable(_theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let is_hovered = matches!(
        status,
        scrollable::Status::Hovered { is_vertical_scrollbar_hovered: true, .. }
            | scrollable::Status::Dragged { is_vertical_scrollbar_dragged: true, .. }
    );
    let thumb_color = if is_hovered {
        Color::from_rgba(0.604, 0.820, 0.773, 0.62)
    } else {
        Color::from_rgba(0.604, 0.820, 0.773, 0.24)
    };
    let rail = scrollable::Rail {
        background: Some(Background::Color(Color::TRANSPARENT)),
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(thumb_color),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 999.0.into(),
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(BG_SURFACE),
            border: Border {
                color: BORDER_SUBTLE,
                width: 1.0,
                radius: 999.0.into(),
            },
            shadow: NO_SHADOW,
            icon: ACCENT_ICE,
        },
    }
}

fn styled_progress_bar(bar_color: Color) -> impl Fn(&Theme) -> progress_bar::Style {
    move |_theme: &Theme| progress_bar::Style {
        background: Background::Color(Color::from_rgb(0.145, 0.190, 0.188)),
        bar: Background::Color(bar_color),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
    }
}

fn styled_rule(_theme: &Theme) -> rule::Style {
    rule::Style {
        color: BORDER_HAIRLINE,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

fn subtle_divider<'a>() -> Element<'a, Message> {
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

impl std::fmt::Display for FullscreenChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pause => write!(f, "Пауза (Pause)"),
            Self::ReduceFps => write!(f, "Снизить FPS (ReduceFps)"),
            Self::Ignore => write!(f, "Игнорировать (Ignore)"),
        }
    }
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
                tracing::debug!("Connected to the overlay daemon");
                daemon_connected = true;
                status = *st;
                *config
            }
            _ => Config::load_or_default().unwrap_or_default(),
        };

        let app = Self {
            tab: Tab::General,
            config,
            status,
            daemon_connected,
            status_banner: String::new(),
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
                    self.status_banner = "Сохранено в config.toml".to_string();
                } else {
                    self.dirty_unsaved = true;
                    self.status_banner = "Изменено на лету".to_string();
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
                            self.status_banner = "Сохранено локально".to_string();
                        }
                        Err(err) => {
                            self.status_banner = format!("Ошибка записи: {err}");
                        }
                    }
                } else {
                    self.dirty_unsaved = true;
                    self.status_banner = "Не сохранено".to_string();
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
                self.status_banner = "Порыв ветра запущен".to_string();
            }
            Message::SaveConfig => {
                self.push_live_config(true);
            }
            Message::SceneSelected(mode) => {
                self.config.scene.primary = mode;
                self.config.scene.secondary = mode.other();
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
        let sidebar = self.view_sidebar();

        let (page_title, page_subtitle, show_reset) = match self.tab {
            Tab::General => (
                "Обзор и пресеты",
                "Состояние демона, выбор профиля качества и статистика по мониторам",
                false,
            ),
            Tab::SnowPhysics => (
                "Снегопад и ветер",
                "Плотность снега, форма снежинок и воздушные потоки в реальном времени",
                true,
            ),
            Tab::DriftsAndInput => (
                "Сугробы и интерактив",
                "Накопление снега на окнах, скругление, инерция и реакция на курсор",
                true,
            ),
            Tab::Rain => (
                "Дождь и жидкое стекло",
                "Дождевые струи, брызги, стекающие капли на окнах и дворник-курсор",
                true,
            ),
            Tab::Atmosphere => (
                "Атмосфера",
                "Прозрачные сосульки, морозный иней, зимняя дымка и оттенок освещения",
                true,
            ),
            Tab::Performance => (
                "Экраны и правила",
                "Ограничение FPS, полноэкранные приложения, батарея и мониторы",
                false,
            ),
        };

        let mut page_header = row![
            column![
                text(page_title).size(24).color(TEXT_PRIMARY),
                text(page_subtitle).size(13).color(TEXT_MUTED),
            ]
            .spacing(3),
            space::horizontal(),
        ]
        .align_y(Alignment::Center);

        if show_reset {
            page_header = page_header.push(
                button(text("Сбросить настройки").size(12))
                    .on_press(Message::ResetToPreset)
                    .padding([7, 13])
                    .style(action_button_style(false)),
            );
        }

        let body: Element<'_, Message> = match self.tab {
            Tab::General => self.view_general(),
            Tab::SnowPhysics => self.view_snow_physics(),
            Tab::DriftsAndInput => self.view_drifts_and_input(),
            Tab::Rain => self.view_rain(),
            Tab::Atmosphere => self.view_atmosphere(),
            Tab::Performance => self.view_performance(),
        };

        let workspace = container(
            column![
                container(page_header).padding(Padding {
                    top: 24.0,
                    right: 30.0,
                    bottom: 18.0,
                    left: 30.0,
                }),
                subtle_divider(),
                scrollable(
                    container(body).padding(Padding {
                        top: 22.0,
                        right: 30.0,
                        bottom: 30.0,
                        left: 30.0,
                    }),
                )
                .style(styled_scrollable)
                .height(Length::Fill),
            ]
            .spacing(0),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_WINDOW)),
            text_color: Some(TEXT_PRIMARY),
            ..Default::default()
        });

        row![sidebar, workspace].height(Length::Fill).into()
    }

    fn view_sidebar(&self) -> Element<'_, Message> {
        let (status_label, status_color) = if !self.daemon_connected {
            ("Оффлайн", TEXT_MUTED)
        } else if self.status.paused {
            ("Пауза", STATUS_WARN)
        } else {
            ("Активен", STATUS_OK)
        };

        let status_pill = container(text(status_label).size(11))
            .padding([3, 9])
            .style(chip_box_style(status_color));

        let fps_pill = container(text(format!("{:.0} FPS", self.status.average_fps)).size(11))
            .padding([3, 9])
            .style(value_pill_style);

        let pause_label = if self.status.paused {
            "Возобновить эффект"
        } else {
            "Поставить на паузу"
        };

        let mode_subtitle = if self.config.scene.mix_enabled {
            "SNOW + RAIN MIX"
        } else if self.config.scene.primary == SceneMode::Rain {
            "RAIN & LIQUID GLASS"
        } else {
            "WINTER OVERLAY"
        };

        let brand = column![
            text("DesktopEffects").size(20).color(TEXT_PRIMARY),
            text(mode_subtitle).size(10).color(TEXT_MUTED),
        ]
        .spacing(4);

        let pace_caption = if self.status.current_pace.is_empty() {
            self.config.performance.pace_mode.label().to_string()
        } else {
            format!("Pace: {}", self.status.current_pace)
        };

        let live_panel = container(
            column![
                row![status_pill, space::horizontal(), fps_pill].align_y(Alignment::Center),
                text(pace_caption).size(10).color(TEXT_MUTED),
                button(text(pause_label).size(12).width(Length::Fill).center())
                    .on_press(Message::TogglePaused)
                    .padding([7, 10])
                    .width(Length::Fill)
                    .style(action_button_style(self.status.paused)),
                button(text("Сдуть порывом ветра").size(12).width(Length::Fill).center())
                    .on_press(Message::BlowAway)
                    .padding([6, 10])
                    .width(Length::Fill)
                    .style(action_button_style(false)),
            ]
            .spacing(8),
        )
        .padding(11)
        .style(recessed_box_style)
        .width(Length::Fill);

        let nav = column![
            text("РАЗДЕЛЫ").size(10).color(TEXT_MUTED),
            nav_item("Обзор и пресеты", Tab::General, self.tab),
            nav_item("Снегопад и ветер", Tab::SnowPhysics, self.tab),
            nav_item("Сугробы и мышь", Tab::DriftsAndInput, self.tab),
            nav_item("Дождь и стекло", Tab::Rain, self.tab),
            nav_item("Атмосфера", Tab::Atmosphere, self.tab),
            nav_item("Экраны и правила", Tab::Performance, self.tab),
        ]
        .spacing(5);

        let save_label = if self.dirty_unsaved {
            "Сохранить *"
        } else {
            "Сохранить конфиг"
        };

        let status_banner = if !self.status_banner.is_empty() {
            self.status_banner.as_str()
        } else if self.daemon_connected {
            "Live IPC активен"
        } else {
            "Нет связи с демоном"
        };
        let mut dock_actions = row![
            button(text(save_label).size(13).width(Length::Fill).center())
                .on_press(Message::SaveConfig)
                .padding([9, 10])
                .width(Length::Fill)
                .style(action_button_style(self.dirty_unsaved)),
        ]
        .spacing(6);

        if self.dirty_unsaved {
            dock_actions = dock_actions.push(
                button(text("Сброс").size(12))
                    .on_press(Message::DiscardChanges)
                    .padding([9, 10])
                    .style(action_button_style(false)),
            );
        }

        let save_dock = container(
            column![
                row![
                    text(if self.dirty_unsaved { "●" } else { "✓" })
                        .size(11)
                        .color(if self.dirty_unsaved {
                            STATUS_WARN
                        } else {
                            STATUS_OK
                        }),
                    text(status_banner)
                        .size(11)
                        .color(if self.dirty_unsaved {
                            STATUS_WARN
                        } else {
                            TEXT_MUTED
                        }),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                dock_actions,
            ]
            .spacing(8),
        )
        .padding(11)
        .style(recessed_box_style)
        .width(Length::Fill);

        container(
            column![
                brand,
                live_panel,
                subtle_divider(),
                nav,
                space::vertical(),
                save_dock,
            ]
            .spacing(20)
            .padding(Padding {
                top: 22.0,
                right: 16.0,
                bottom: 16.0,
                left: 16.0,
            }),
        )
        .width(Length::Fixed(224.0))
        .height(Length::Fill)
        .style(sidebar_style)
        .into()
    }

    fn view_general(&self) -> Element<'_, Message> {
        let table = PresetTable::builtin();

        let mut row_top = row![].spacing(10);
        for &preset in &PresetKind::BUILTINS[..3] {
            row_top = row_top.push(self.preset_card(preset, table));
        }

        let mut row_bottom = row![].spacing(10);
        for &preset in &PresetKind::BUILTINS[3..] {
            row_bottom = row_bottom.push(self.preset_card(preset, table));
        }

        let gnome_text = match &self.status.gnome_extension_status {
            GnomeExtensionStatus::NotApplicable => "Не требуется".to_string(),
            GnomeExtensionStatus::Active => "Активно".to_string(),
            GnomeExtensionStatus::NeedsRelogin => "Нужен релогин".to_string(),
            GnomeExtensionStatus::NotInstalled => "Не установлено".to_string(),
            GnomeExtensionStatus::Disabled => "Отключено".to_string(),
            GnomeExtensionStatus::Error(err) => format!("Ошибка: {err}"),
        };

        let power_text = if self.status.on_battery {
            "От батареи"
        } else {
            "От сети (AC)"
        };

        let fs_text = self
            .status
            .fullscreen_paused_by
            .as_deref()
            .unwrap_or("Нет активных");

        let telemetry_row = row![
            metric_tile(
                "СРЕДА И БЭКЕНД",
                self.status.backend.display_name().to_string(),
                format!("GNOME Bridge: {gnome_text}"),
                ACCENT_ICE,
            ),
            metric_tile(
                "ПИТАНИЕ",
                power_text.to_string(),
                format!(
                    "Эконом-пресет: {}",
                    self.config.performance.battery_preset.label()
                ),
                if self.status.on_battery {
                    STATUS_WARN
                } else {
                    STATUS_OK
                },
            ),
            metric_tile(
                "ПОЛНОЭКРАННЫЙ ТРИГГЕР",
                fs_text.to_string(),
                format!(
                    "Исключений: {}",
                    self.config.performance.fullscreen_blacklist.len()
                ),
                if self.status.fullscreen_paused_by.is_some() {
                    STATUS_WARN
                } else {
                    TEXT_SECONDARY
                },
            ),
        ]
        .spacing(10);

        let monitor_info_map: HashMap<&str, &MonitorInfo> = self
            .status
            .active_monitors
            .iter()
            .map(|m| (m.name.as_str(), m))
            .collect();

        let mut monitors_col = column![].spacing(8);
        if self.status.per_monitor_fps.is_empty() {
            monitors_col = monitors_col.push(
                text("Ожидание данных от мониторов — запустите демон для live-телеметрии")
                    .size(13)
                    .color(TEXT_MUTED),
            );
        } else {
            for (name, fps) in &self.status.per_monitor_fps {
                let enabled = self.config.is_monitor_enabled(name);
                let info = monitor_info_map.get(name.as_str()).copied();
                let meta = info
                    .map(|m| format!("{}×{} @ {:.0} Гц", m.width, m.height, m.refresh_hz))
                    .unwrap_or_else(|| "Подключённый дисплей".to_string());
                let hz = info
                    .map(|m| m.refresh_hz.max(1.0))
                    .unwrap_or(60.0);
                let ratio = (*fps / hz).clamp(0.0, 1.0);

                monitors_col = monitors_col.push(
                    container(
                        column![
                            row![
                                column![
                                    text(name).size(14).color(TEXT_PRIMARY),
                                    text(meta).size(11).color(TEXT_MUTED),
                                ]
                                .spacing(2),
                                space::horizontal(),
                                container(text(if enabled { "Вкл" } else { "Выкл" }).size(11))
                                    .padding([3, 9])
                                    .style(chip_box_style(if enabled {
                                        STATUS_OK
                                    } else {
                                        TEXT_MUTED
                                    })),
                                container(text(format!("{fps:.1} FPS")).size(12))
                                    .padding([4, 10])
                                    .style(value_pill_style),
                            ]
                            .spacing(8)
                            .align_y(Alignment::Center),
                            progress_bar(0.0..=1.0, if enabled { ratio } else { 0.0 })
                                .girth(4.5)
                                .style(styled_progress_bar(if enabled {
                                    ACCENT_ICE
                                } else {
                                    TEXT_MUTED
                                })),
                        ]
                        .spacing(8),
                    )
                    .padding([10, 12])
                    .style(card_box_style)
                    .width(Length::Fill),
                );
            }
        }

        let scene_rail = container(
            row![
                segment_btn(
                    "Снег",
                    !self.config.scene.mix_enabled && self.config.scene.primary == SceneMode::Snow,
                    Message::SceneSelected(SceneMode::Snow),
                ),
                segment_btn(
                    "Дождь",
                    !self.config.scene.mix_enabled && self.config.scene.primary == SceneMode::Rain,
                    Message::SceneSelected(SceneMode::Rain),
                ),
                segment_btn(
                    "Микс (Снег + Дождь)",
                    self.config.scene.mix_enabled,
                    Message::MixToggled(!self.config.scene.mix_enabled),
                ),
            ]
            .spacing(4),
        )
        .padding(4)
        .style(segmented_rail_style)
        .width(Length::Fill);

        column![
            telemetry_row,
            section_card(
                "Режим погодного эффекта",
                "Переключайте снег, дождь с каплями «жидкого стекла» или одновременный микс обоих режимов",
                scene_rail,
            ),
            section_card(
                "Профиль графики",
                "Определяет бюджет частиц, шаг сетки симуляции и набор визуальных эффектов",
                column![row_top, row_bottom].spacing(10),
            ),
            section_card(
                "Активные дисплеи",
                "Независимый рендеринг для каждого монитора без блокировки высокой герцовки",
                monitors_col,
            ),
        ]
        .spacing(16)
        .into()
    }

    fn preset_card<'a>(
        &'a self,
        preset: PresetKind,
        table: &'a PresetTable,
    ) -> Element<'a, Message> {
        let active = self.config.active_preset == preset;
        let q = table.get(preset);
        let (subtitle, load_ratio) = match preset {
            PresetKind::Pentium => ("Эконом · 30 FPS", 0.16),
            PresetKind::Low => ("Ноутбук · 60 FPS", 0.34),
            PresetKind::Mid => ("Баланс · Иней + Сосульки", 0.56),
            PresetKind::High => ("144 Гц · Вьюга + Тинт", 0.78),
            PresetKind::SuperMegaUltra => ("Максимум · Сетка 1×1 px", 1.0),
            PresetKind::Custom => ("Пользовательский", 0.5),
        };
        let specs = format!(
            "{} ч.  ·  {}×{} px",
            format_thousands(q.max_particles_per_monitor),
            q.grid_cell_size_px,
            q.grid_cell_size_px
        );

        let badge: Element<'a, Message> = if active {
            container(text("Выбран").size(10))
                .padding([2, 8])
                .style(chip_box_style(ACCENT_ICE))
                .into()
        } else {
            text("").size(10).into()
        };

        button(
            column![
                row![
                    text(preset.label()).size(14).color(TEXT_PRIMARY),
                    space::horizontal(),
                    badge,
                ]
                .align_y(Alignment::Center),
                text(subtitle).size(11).color(TEXT_MUTED),
                progress_bar(0.0..=1.0, load_ratio)
                    .girth(4.0)
                    .style(styled_progress_bar(if active {
                        ACCENT_ICE_HOVER
                    } else {
                        Color::from_rgb(0.28, 0.48, 0.74)
                    })),
                text(specs).size(11).color(TEXT_SECONDARY),
            ]
            .spacing(6),
        )
        .on_press(Message::ApplyPreset(preset))
        .padding([11, 12])
        .width(Length::Fill)
        .style(preset_card_button_style(active))
        .into()
    }

    fn view_snow_physics(&self) -> Element<'_, Message> {
        let s = &self.config.snow;
        let compass = wind_compass(s.wind_direction_deg);
        let approx_particles = ((self.config.quality.max_particles_per_monitor as f32)
            * s.intensity)
            .round()
            .clamp(0.0, self.config.quality.max_particles_per_monitor as f32)
            as u32;

        let style_presets = container(
            row![
                segment_btn("Мягкое боке", (s.style_mix - 0.0).abs() < 0.08, Message::StyleMixChanged(0.0)),
                segment_btn("Смешанный", (s.style_mix - 0.45).abs() < 0.15, Message::StyleMixChanged(0.45)),
                segment_btn("Кристаллы", (s.style_mix - 1.0).abs() < 0.08, Message::StyleMixChanged(1.0)),
            ]
            .spacing(4),
        )
        .padding(4)
        .style(segmented_rail_style)
        .width(Length::Fill);

        let wind_quick = container(
            row![
                segment_btn("← Слева", (s.wind_direction_deg - 180.0).abs() < 12.0, Message::WindDirectionChanged(180.0)),
                segment_btn("↙ Косой", (s.wind_direction_deg - 135.0).abs() < 12.0, Message::WindDirectionChanged(135.0)),
                segment_btn("↓ Отвес", (s.wind_direction_deg - 90.0).abs() < 12.0, Message::WindDirectionChanged(90.0)),
                segment_btn("↘ Косой", (s.wind_direction_deg - 45.0).abs() < 12.0, Message::WindDirectionChanged(45.0)),
                segment_btn("→ Справа", s.wind_direction_deg < 12.0 || s.wind_direction_deg > 348.0, Message::WindDirectionChanged(0.0)),
            ]
            .spacing(4),
        )
        .padding(4)
        .style(segmented_rail_style)
        .width(Length::Fill);

        column![
            section_card(
                "Поток и форма снежинок",
                "Количество активных частиц, масштаб и баланс между боке и кристаллами",
                column![
                    row![
                        slider_tile(
                            "Интенсивность",
                            format!("{:.2}× (~{} ч.)", s.intensity, format_thousands(approx_particles)),
                            0.0..=2.0,
                            s.intensity,
                            0.02,
                            Message::IntensityChanged,
                        ),
                        slider_tile(
                            "Размер снежинок",
                            format!("{:.1} px", s.flake_size_px),
                            1.5..=18.0,
                            s.flake_size_px,
                            0.2,
                            Message::FlakeSizeChanged,
                        ),
                    ]
                    .spacing(12),
                    subtle_divider(),
                    slider_row(
                        "Прозрачность снега (0% = скрыт, 100% = плотный)",
                        format!("{:.0}%", s.opacity * 100.0),
                        0.0..=1.0,
                        s.opacity,
                        0.02,
                        Message::OpacityChanged,
                    ),
                    subtle_divider(),
                    slider_row(
                        "Форма (0% = мягкое боке, 100% = 6-лучевая снежинка)",
                        format!("{:.0}%", s.style_mix * 100.0),
                        0.0..=1.0,
                        s.style_mix,
                        0.02,
                        Message::StyleMixChanged,
                    ),
                    style_presets,
                ]
                .spacing(14),
            ),
            section_card(
                "Ветер и турбулентность",
                "Сила воздушного потока, порывистость и угол падения снега",
                column![
                    row![
                        slider_tile(
                            "Сила ветра",
                            format!("{:.0} px/s", s.wind_strength),
                            -150.0..=150.0,
                            s.wind_strength,
                            1.0,
                            Message::WindStrengthChanged,
                        ),
                        slider_tile(
                            "Порывистость",
                            format!("{:.2}", s.gustiness),
                            0.0..=2.0,
                            s.gustiness,
                            0.05,
                            Message::GustinessChanged,
                        ),
                    ]
                    .spacing(12),
                    subtle_divider(),
                    slider_row(
                        "Направление ветра",
                        format!("{:.0}° {compass}", s.wind_direction_deg),
                        0.0..=360.0,
                        s.wind_direction_deg,
                        1.0,
                        Message::WindDirectionChanged,
                    ),
                    wind_quick,
                ]
                .spacing(14),
            ),
        ]
        .spacing(16)
        .into()
    }

    fn view_drifts_and_input(&self) -> Element<'_, Message> {
        let s = &self.config.snow;

        column![
            section_card(
                "Накопление и таяние сугробов",
                "Оседание снега на верхние грани окон, сползание комков с краёв и таяние",
                column![
                    row![
                        slider_tile(
                            "Скорость накопления",
                            format!("{:.2}×", s.accumulation_rate),
                            0.0..=2.5,
                            s.accumulation_rate,
                            0.05,
                            Message::AccumulationChanged,
                        ),
                        slider_tile(
                            "Макс. высота сугробов",
                            format!("{:.0} px", s.max_drift_height_px),
                            0.0..=80.0,
                            s.max_drift_height_px,
                            1.0,
                            Message::MaxDriftChanged,
                        ),
                    ]
                    .spacing(12),
                    row![
                        slider_tile(
                            "Лавины / срыв с краёв",
                            format!("{:.2}", s.avalanche_rate),
                            0.0..=2.0,
                            s.avalanche_rate,
                            0.05,
                            Message::AvalancheChanged,
                        ),
                        slider_tile(
                            "Скорость таяния",
                            format!("{:.2}", s.melt_rate),
                            0.0..=1.5,
                            s.melt_rate,
                            0.02,
                            Message::MeltRateChanged,
                        ),
                    ]
                    .spacing(12),
                ]
                .spacing(14),
            ),
            section_card(
                "Взаимодействие с курсором и окнами",
                "Разметание сугробов и снежинок курсором, сброс снега при резком перемещении окон",
                column![
                    row![
                        slider_tile(
                            "Радиус влияния курсора",
                            format!("{:.0} px", s.cursor_radius_px),
                            0.0..=250.0,
                            s.cursor_radius_px,
                            5.0,
                            Message::CursorRadiusChanged,
                        ),
                        slider_tile(
                            "Сила отталкивания",
                            format!("{:.2}×", s.cursor_force),
                            0.0..=3.0,
                            s.cursor_force,
                            0.05,
                            Message::CursorForceChanged,
                        ),
                    ]
                    .spacing(12),
                    subtle_divider(),
                    slider_row(
                        "Чувствительность отряхивания окнами",
                        format!("{:.2}×", s.window_shake_sensitivity),
                        0.0..=3.0,
                        s.window_shake_sensitivity,
                        0.05,
                        Message::ShakeSensitivityChanged,
                    ),
                ]
                .spacing(14),
            ),
            section_card(
                "Скругление углов и визуал сугробов",
                "Физика шапок снега на скруглённых окнах, блеск кристаллов и тинт теней от обоев",
                column![
                    row![
                        column![
                            text("Скруглённые углы окон").size(13).color(TEXT_PRIMARY),
                            text("Снег естественно обтекает закругления заголовков окон")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(s.rounded_corners)
                            .style(styled_toggler)
                            .on_toggle(Message::RoundedCornersToggled),
                    ]
                    .align_y(Alignment::Center),
                    slider_row(
                        "Радиус скругления углов",
                        format!("{:.0} px", s.corner_radius_px),
                        0.0..=18.0,
                        s.corner_radius_px,
                        1.0,
                        Message::CornerRadiusChanged,
                    ),
                    subtle_divider(),
                    row![
                        column![
                            text("Мерцающие блики на сугробах").size(13).color(TEXT_PRIMARY),
                            text("Редкие искры снежинок на освещённых гребнях")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(s.drift_sparkles)
                            .style(styled_toggler)
                            .on_toggle(Message::DriftSparklesToggled),
                    ]
                    .align_y(Alignment::Center),
                    row![
                        column![
                            text("Тинт теней от обоев").size(13).color(TEXT_PRIMARY),
                            text("Подкрашивает тени сугробов оттенком нижней части обоев")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(s.wallpaper_shadow_tint)
                            .style(styled_toggler)
                            .on_toggle(Message::WallpaperShadowTintToggled),
                    ]
                    .align_y(Alignment::Center),
                ]
                .spacing(12),
            ),
        ]
        .spacing(16)
        .into()
    }

    fn view_rain(&self) -> Element<'_, Message> {
        let r = &self.config.rain;

        let enable_banner: Element<'_, Message> = if !self.config.scene.has_rain() {
            container(
                row![
                    column![
                        text("Режим дождя сейчас не активен").size(13).color(TEXT_PRIMARY),
                        text("Включите «Дождь» или «Микс (Снег + Дождь)», чтобы увидеть эффект на экране")
                            .size(11)
                            .color(TEXT_MUTED),
                    ]
                    .spacing(2),
                    space::horizontal(),
                    button(text("Включить дождь").size(12))
                        .on_press(Message::SceneSelected(SceneMode::Rain))
                        .padding([7, 12])
                        .style(action_button_style(true)),
                    button(text("Микс со снегом").size(12))
                        .on_press(Message::MixToggled(true))
                        .padding([7, 12])
                        .style(action_button_style(false)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([12, 14])
            .style(card_box_style)
            .width(Length::Fill)
            .into()
        } else {
            space::horizontal().width(Length::Shrink).height(Length::Shrink).into()
        };

        column![
            enable_banner,
            section_card(
                "Поток дождя и ветер",
                "Двухслойные струи (тёмная оболочка + яркое ядро), читаемые на любом фоне",
                column![
                    row![
                        slider_tile(
                            "Интенсивность ливня",
                            format!("{:.2}×", r.intensity),
                            0.0..=2.5,
                            r.intensity,
                            0.05,
                            Message::RainIntensityChanged,
                        ),
                        slider_tile(
                            "Размер капель и струй",
                            format!("{:.2}×", r.drop_size),
                            0.5..=2.2,
                            r.drop_size,
                            0.05,
                            Message::RainDropSizeChanged,
                        ),
                    ]
                    .spacing(12),
                    row![
                        slider_tile(
                            "Прозрачность дождя",
                            format!("{:.0}%", r.opacity * 100.0),
                            0.0..=1.0,
                            r.opacity,
                            0.02,
                            Message::RainOpacityChanged,
                        ),
                        slider_tile(
                            "Снос ветром (множитель)",
                            format!("{:.1}×", r.wind_sensitivity),
                            0.0..=5.0,
                            r.wind_sensitivity,
                            0.1,
                            Message::RainWindSensitivityChanged,
                        ),
                    ]
                    .spacing(12),
                    subtle_divider(),
                    slider_row(
                        "Дождевая дымка",
                        format!("{:.0}%", r.mist_intensity * 100.0),
                        0.0..=1.0,
                        r.mist_intensity,
                        0.02,
                        Message::RainMistChanged,
                    ),
                ]
                .spacing(14),
            ),
            section_card(
                "«Жидкое стекло» на окнах и брызги",
                "Стекающие капли с бликами и преломлением, свисание под нижней гранью, стирание курсором",
                column![
                    row![
                        column![
                            text("Капли воды на окнах (Liquid Glass)")
                                .size(13)
                                .color(TEXT_PRIMARY),
                            text("Метабольное скалярное поле, слияние, мокрый след и свисание снизу")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(r.glass_drops_enabled)
                            .style(styled_toggler)
                            .on_toggle(Message::RainGlassDropsToggled),
                    ]
                    .align_y(Alignment::Center),
                    subtle_divider(),
                    row![
                        column![
                            text("Баллистические брызги")
                                .size(13)
                                .color(TEXT_PRIMARY),
                            text("Отскакивающие капельки при ударе о верхнюю кромку окон и низ экрана")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(r.splashes_enabled)
                            .style(styled_toggler)
                            .on_toggle(Message::RainSplashesToggled),
                    ]
                    .align_y(Alignment::Center),
                    subtle_divider(),
                    row![
                        column![
                            text("Курсор-«дворник»")
                                .size(13)
                                .color(TEXT_PRIMARY),
                            text("Быстрое движение мыши стирает плёнку, размазывает капли и сбивает свисающие")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(r.cursor_wiper_enabled)
                            .style(styled_toggler)
                            .on_toggle(Message::RainCursorWiperToggled),
                    ]
                    .align_y(Alignment::Center),
                ]
                .spacing(12),
            ),
        ]
        .spacing(16)
        .into()
    }

    fn view_atmosphere(&self) -> Element<'_, Message> {
        let a = &self.config.atmosphere;

        column![
            section_card(
                "Кристаллические сосульки",
                "Полупрозрачные сосульки с бликами вдоль верхней кромки и под нижними краями окон",
                column![
                    row![
                        column![
                            text("Отображать сосульки").size(13).color(TEXT_PRIMARY),
                            text("Ломаются на ледяные осколки при резком движении окна")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(a.icicles_enabled)
                            .style(styled_toggler)
                            .on_toggle(Message::IciclesToggled),
                    ]
                    .align_y(Alignment::Center),
                    subtle_divider(),
                    slider_row(
                        "Максимальная длина сосулек",
                        format!("{:.0} px", a.icicle_max_length_px),
                        6.0..=110.0,
                        a.icicle_max_length_px,
                        1.0,
                        Message::IcicleLengthChanged,
                    ),
                ]
                .spacing(14),
            ),
            section_card(
                "Морозный иней по периметру",
                "Кристаллический ледяной узор по краям и углам мониторов",
                column![
                    row![
                        column![
                            text("Включить морозный иней").size(13).color(TEXT_PRIMARY),
                            text("Процедурный узор Вороного вдоль границ экрана")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(a.frost_enabled)
                            .style(styled_toggler)
                            .on_toggle(Message::FrostToggled),
                    ]
                    .align_y(Alignment::Center),
                    subtle_divider(),
                    slider_row(
                        "Плотность инея",
                        format!("{:.0}%", a.frost_density * 100.0),
                        0.0..=1.0,
                        a.frost_density,
                        0.02,
                        Message::FrostDensityChanged,
                    ),
                ]
                .spacing(14),
            ),
            section_card(
                "Вьюга и освещение",
                "Атмосферная дымка и адаптация оттенка снега/льда ко времени суток",
                column![
                    slider_row(
                        "Интенсивность вьюги / дымки",
                        format!("{:.0}%", a.fog_blizzard_intensity * 100.0),
                        0.0..=1.0,
                        a.fog_blizzard_intensity,
                        0.02,
                        Message::FogIntensityChanged,
                    ),
                    subtle_divider(),
                    row![
                        column![
                            text("Цветовой тинт по времени суток")
                                .size(13)
                                .color(TEXT_PRIMARY),
                            text("Тёплый рассвет/закат и прохладная лунная ночь")
                                .size(11)
                                .color(TEXT_MUTED),
                        ]
                        .spacing(2),
                        space::horizontal(),
                        toggler(a.time_of_day_tint)
                            .style(styled_toggler)
                            .on_toggle(Message::TimeOfDayToggled),
                    ]
                    .align_y(Alignment::Center),
                ]
                .spacing(14),
            ),
        ]
        .spacing(16)
        .into()
    }

    fn view_performance(&self) -> Element<'_, Message> {
        let p = &self.config.performance;
        let current_fs_choice = match p.fullscreen_action {
            FullscreenAction::Pause => FullscreenChoice::Pause,
            FullscreenAction::ReduceFps(_) => FullscreenChoice::ReduceFps,
            FullscreenAction::Ignore => FullscreenChoice::Ignore,
        };

        let fs_segmented = container(
            row![
                segment_btn(
                    "Пауза + скрыть",
                    current_fs_choice == FullscreenChoice::Pause,
                    Message::FullscreenModeSelected(FullscreenChoice::Pause),
                ),
                segment_btn(
                    "Снизить FPS",
                    current_fs_choice == FullscreenChoice::ReduceFps,
                    Message::FullscreenModeSelected(FullscreenChoice::ReduceFps),
                ),
                segment_btn(
                    "Игнорировать",
                    current_fs_choice == FullscreenChoice::Ignore,
                    Message::FullscreenModeSelected(FullscreenChoice::Ignore),
                ),
            ]
            .spacing(4),
        )
        .padding(4)
        .style(segmented_rail_style)
        .width(Length::Fill);

        let pace_segmented = container(
            row![
                segment_btn(
                    "Адаптивный (Pace)",
                    p.pace_mode == PaceMode::Adaptive,
                    Message::PaceModeSelected(PaceMode::Adaptive),
                ),
                segment_btn(
                    "Фиксированный (Макс.)",
                    p.pace_mode == PaceMode::Fixed,
                    Message::PaceModeSelected(PaceMode::Fixed),
                ),
            ]
            .spacing(4),
        )
        .padding(4)
        .style(segmented_rail_style)
        .width(Length::Fill);

        let mut fs_col = column![
            column![
                text("Режим частоты кадров (Pace)").size(13).color(TEXT_PRIMARY),
                text("Calm (24-30 FPS в покое) · Lively (до 60) · Interactive (полная герцовка при движении)")
                    .size(11)
                    .color(TEXT_MUTED),
                pace_segmented,
            ]
            .spacing(6),
            subtle_divider(),
            slider_u32_row(
                "Глобальный лимит FPS (0 = герцовка монитора)",
                if p.fps_cap == 0 {
                    "Авто".to_string()
                } else {
                    format!("{} FPS", p.fps_cap)
                },
                0..=165,
                p.fps_cap,
                Message::FpsCapChanged,
            ),
            subtle_divider(),
            row![
                column![
                    text("Показывать на скриншотах и записи экрана")
                        .size(13)
                        .color(TEXT_PRIMARY),
                    text("Когда выключено, скрывает оверлей от захватов экрана на KWin/Windows")
                        .size(11)
                        .color(TEXT_MUTED),
                ]
                .spacing(2),
                space::horizontal(),
                toggler(p.show_in_screenshots)
                    .style(styled_toggler)
                    .on_toggle(Message::ShowInScreenshotsToggled),
            ]
            .align_y(Alignment::Center),
            row![
                column![
                    text("Ставить на паузу при блокировке экрана")
                        .size(13)
                        .color(TEXT_PRIMARY),
                    text("Отслеживает org.freedesktop.ScreenSaver и экономит GPU на заблокированном ПК")
                        .size(11)
                        .color(TEXT_MUTED),
                ]
                .spacing(2),
                space::horizontal(),
                toggler(p.pause_on_screen_lock)
                    .style(styled_toggler)
                    .on_toggle(Message::PauseOnScreenLockToggled),
            ]
            .align_y(Alignment::Center),
            subtle_divider(),
            column![
                text("Поведение при полноэкранном приложении")
                    .size(13)
                    .color(TEXT_PRIMARY),
                fs_segmented,
            ]
            .spacing(8),
        ]
        .spacing(12);

        if let FullscreenAction::ReduceFps(fps) = p.fullscreen_action {
            fs_col = fs_col.push(slider_u32_row(
                "Целевой FPS во время полноэкранного режима",
                format!("{fps} FPS"),
                5..=60,
                fps,
                Message::FullscreenReduceFpsChanged,
            ));
        }

        let mut picker_col = column![].spacing(6);
        if !self.open_window_classes.is_empty() {
            picker_col = picker_col.push(
                text("Открытые окна (нажмите, чтобы добавить в исключения):")
                    .size(11)
                    .color(TEXT_MUTED),
            );
            for chunk in self.open_window_classes.chunks(4) {
                let mut r = row![].spacing(6);
                for win_class in chunk {
                    r = r.push(
                        button(text(format!("+ {win_class}")).size(11))
                            .on_press(Message::AddWindowClassFromPicker(win_class.clone()))
                            .padding([5, 10])
                            .style(chip_button_style(false)),
                    );
                }
                picker_col = picker_col.push(r);
            }
        }

        let mut blacklist_col = column![].spacing(6);
        if p.fullscreen_blacklist.is_empty() {
            blacklist_col = blacklist_col.push(
                text("Список исключений пуст")
                    .size(12)
                    .color(TEXT_MUTED),
            );
        } else {
            let indexed: Vec<(usize, &String)> = p.fullscreen_blacklist.iter().enumerate().collect();
            for chunk in indexed.chunks(4) {
                let mut r = row![].spacing(6);
                for &(idx, item) in chunk {
                    r = r.push(
                        button(text(format!("{item}  ×")).size(12))
                            .on_press(Message::RemoveBlacklistEntry(idx))
                            .padding([5, 11])
                            .style(chip_button_style(true)),
                    );
                }
                blacklist_col = blacklist_col.push(r);
            }
        }

        let mut whitelist_picker_col = column![].spacing(6);
        if !self.open_window_classes.is_empty() {
            whitelist_picker_col = whitelist_picker_col.push(
                text("Открытые окна (нажмите, чтобы добавить в принудительную паузу):")
                    .size(11)
                    .color(TEXT_MUTED),
            );
            for chunk in self.open_window_classes.chunks(4) {
                let mut r = row![].spacing(6);
                for win_class in chunk {
                    r = r.push(
                        button(text(format!("+ {win_class}")).size(11))
                            .on_press(Message::AddWindowClassToWhitelist(win_class.clone()))
                            .padding([5, 10])
                            .style(chip_button_style(false)),
                    );
                }
                whitelist_picker_col = whitelist_picker_col.push(r);
            }
        }

        let mut whitelist_col = column![].spacing(6);
        if p.fullscreen_whitelist.is_empty() {
            whitelist_col = whitelist_col.push(
                text("Список принудительной паузы пуст")
                    .size(12)
                    .color(TEXT_MUTED),
            );
        } else {
            let indexed: Vec<(usize, &String)> = p.fullscreen_whitelist.iter().enumerate().collect();
            for chunk in indexed.chunks(4) {
                let mut r = row![].spacing(6);
                for &(idx, item) in chunk {
                    r = r.push(
                        button(text(format!("{item}  ×")).size(12))
                            .on_press(Message::RemoveWhitelistEntry(idx))
                            .padding([5, 11])
                            .style(chip_button_style(true)),
                    );
                }
                whitelist_col = whitelist_col.push(r);
            }
        }

        let battery_presets: Vec<PresetChoice> = PresetKind::BUILTINS
            .iter()
            .copied()
            .map(PresetChoice)
            .collect();

        let monitor_info_map: HashMap<&str, &MonitorInfo> = self
            .status
            .active_monitors
            .iter()
            .map(|m| (m.name.as_str(), m))
            .collect();

        let mut monitors_col = column![].spacing(8);
        let mut monitor_names: BTreeSet<String> = self.config.monitors.keys().cloned().collect();
        for m in &self.status.active_monitors {
            monitor_names.insert(m.name.clone());
        }
        if monitor_names.is_empty() {
            monitors_col = monitors_col.push(
                text("Список мониторов появится при подключении к демону")
                    .size(13)
                    .color(TEXT_MUTED),
            );
        } else {
            for name in monitor_names {
                let enabled = self.config.is_monitor_enabled(&name);
                let fps_override = self
                    .config
                    .monitors
                    .get(&name)
                    .and_then(|o| o.fps_cap_override)
                    .unwrap_or(0);
                let name_toggle = name.clone();
                let name_fps = name.clone();
                let specs = monitor_info_map
                    .get(name.as_str())
                    .map(|m| format!("{}×{} @ {:.0} Гц", m.width, m.height, m.refresh_hz))
                    .unwrap_or_else(|| "Настроен в config.toml".to_string());

                monitors_col = monitors_col.push(
                    container(
                        column![
                            row![
                                checkbox(enabled)
                                    .label(name)
                                    .style(styled_checkbox)
                                    .on_toggle(move |val| {
                                        Message::MonitorToggled(name_toggle.clone(), val)
                                    }),
                                space::horizontal(),
                                container(text(specs).size(11))
                                    .padding([3, 9])
                                    .style(value_pill_style),
                            ]
                            .align_y(Alignment::Center),
                            slider_u32_row(
                                "Индивидуальный лимит FPS (0 = как в профиле)",
                                if fps_override == 0 {
                                    "Авто".to_string()
                                } else {
                                    format!("{fps_override} FPS")
                                },
                                0..=165,
                                fps_override,
                                move |v| Message::MonitorFpsCapChanged(name_fps.clone(), v),
                            ),
                        ]
                        .spacing(8),
                    )
                    .padding([10, 12])
                    .style(card_box_style)
                    .width(Length::Fill),
                );
            }
        }

        column![
            section_card(
                "Частота кадров и полноэкранный режим",
                "Автоматическое скрытие оверлея или снижение нагрузки в играх и видео",
                fs_col,
            ),
            section_card(
                "Исключения полноэкранного режима",
                "Укажите app_class окон, для которых снег продолжит идти поверх",
                column![
                    row![
                        text_input("Например: mpv или firefox", &self.blacklist_input)
                            .style(styled_text_input)
                            .padding([8, 11])
                            .on_input(Message::BlacklistInputChanged)
                            .on_submit(Message::AddBlacklistEntry),
                        button(text("Добавить").size(12))
                            .on_press(Message::AddBlacklistEntry)
                            .padding([8, 14])
                            .style(action_button_style(true)),
                        button(text("Обновить окна").size(12))
                            .on_press(Message::FetchOpenWindows)
                            .padding([8, 12])
                            .style(action_button_style(false)),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    picker_col,
                    subtle_divider(),
                    blacklist_col,
                ]
                .spacing(10),
            ),
            section_card(
                "Принудительная пауза для приложений",
                "Укажите app_class окон (например, borderless-игр), при появлении которых эффект всегда ставится на паузу",
                column![
                    row![
                        text_input("Например: steam_app_1234", &self.whitelist_input)
                            .style(styled_text_input)
                            .padding([8, 11])
                            .on_input(Message::WhitelistInputChanged)
                            .on_submit(Message::AddWhitelistEntry),
                        button(text("Добавить").size(12))
                            .on_press(Message::AddWhitelistEntry)
                            .padding([8, 14])
                            .style(action_button_style(true)),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                    whitelist_picker_col,
                    subtle_divider(),
                    whitelist_col,
                ]
                .spacing(10),
            ),
            section_card(
                "Питание от батареи",
                "Автоматическая экономия энергии на ноутбуках при отключении сети",
                column![
                    row![
                        text("Автоматически снижать пресет от батареи")
                            .size(13)
                            .color(TEXT_PRIMARY),
                        space::horizontal(),
                        toggler(p.battery_saver_enabled)
                            .style(styled_toggler)
                            .on_toggle(Message::BatterySaverToggled),
                    ]
                    .align_y(Alignment::Center),
                    row![
                        text("Пресет от батареи").size(13).color(TEXT_PRIMARY),
                        space::horizontal(),
                        pick_list(
                            battery_presets,
                            Some(PresetChoice(p.battery_preset)),
                            |c| Message::BatteryPresetSelected(c.0),
                        )
                        .style(styled_pick_list)
                        .menu_style(styled_menu)
                        .padding([6, 12]),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                    row![
                        text("Уведомлять о переходе на батарею")
                            .size(13)
                            .color(TEXT_PRIMARY),
                        space::horizontal(),
                        toggler(p.battery_notify)
                            .style(styled_toggler)
                            .on_toggle(Message::BatteryNotifyToggled),
                    ]
                    .align_y(Alignment::Center),
                ]
                .spacing(10),
            ),
            section_card(
                "Управление мониторами",
                "Включение снега и собственный предел FPS для каждого дисплея",
                monitors_col,
            ),
        ]
        .spacing(16)
        .into()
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
        "→ (вправо)"
    } else if d < 67.5 {
        "↘ (вправо-вниз)"
    } else if d < 112.5 {
        "↓ (вниз)"
    } else if d < 157.5 {
        "↙ (влево-вниз)"
    } else if d < 202.5 {
        "← (влево)"
    } else if d < 247.5 {
        "↖ (влево-вверх)"
    } else if d < 292.5 {
        "↑ (вверх)"
    } else {
        "↗ (вправо-вверх)"
    }
}

fn nav_item<'a>(label: &'a str, tab: Tab, current: Tab) -> Element<'a, Message> {
    let active = tab == current;
    button(text(label).size(13))
        .on_press(Message::SelectTab(tab))
        .padding([10, 12])
        .width(Length::Fill)
        .style(nav_button_style(active))
        .into()
}

fn segment_btn<'a>(label: &'a str, active: bool, msg: Message) -> Element<'a, Message> {
    button(text(label).size(12).width(Length::Fill).center())
        .on_press(msg)
        .padding([6, 8])
        .width(Length::Fill)
        .style(segment_button_style(active))
        .into()
}

fn section_card<'a>(
    title: &'a str,
    subtitle: &'a str,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(
        column![
            column![
                text(title).size(16).color(TEXT_PRIMARY),
                text(subtitle).size(12).color(TEXT_MUTED),
            ]
            .spacing(4),
            subtle_divider(),
            content.into(),
        ]
        .spacing(14),
    )
    .padding(18)
    .style(surface_box_style)
    .width(Length::Fill)
    .into()
}

fn metric_tile<'a>(
    title: &'a str,
    value: String,
    caption: String,
    accent: Color,
) -> Element<'a, Message> {
    container(
        column![
            text(title).size(10).color(TEXT_MUTED),
            text(value).size(16).color(TEXT_PRIMARY),
            text(caption).size(11).color(accent),
        ]
        .spacing(5),
    )
    .padding([14, 15])
    .style(card_box_style)
    .width(Length::Fill)
    .into()
}

fn slider_tile<'a>(
    label: &'a str,
    value_label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
) -> Element<'a, Message> {
    // Controls sit directly on the section surface instead of creating another card layer.
    container(slider_row(label, value_label, range, value, step, on_change))
        .padding([5, 2])
        .width(Length::Fill)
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
            text(label).size(13).color(TEXT_SECONDARY),
            space::horizontal(),
            container(text(value_label).size(11))
                .padding([3, 8])
                .style(value_pill_style),
        ]
        .align_y(Alignment::Center),
        slider(range, value, on_change)
            .step(step)
            .style(styled_slider),
    ]
    .spacing(8)
    .into()
}

fn slider_u32_row<'a>(
    label: &'a str,
    value_label: String,
    range: std::ops::RangeInclusive<u32>,
    value: u32,
    on_change: impl Fn(u32) -> Message + 'a,
) -> Element<'a, Message> {
    column![
        row![
            text(label).size(13).color(TEXT_SECONDARY),
            space::horizontal(),
            container(text(value_label).size(11))
                .padding([3, 8])
                .style(value_pill_style),
        ]
        .align_y(Alignment::Center),
        slider(range, value, on_change)
            .step(1u32)
            .style(styled_slider),
    ]
    .spacing(8)
    .into()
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

#[cfg(windows)]
pub fn send_daemon_request(request: IpcRequest) -> Result<IpcResponse, String> {
    de_core::ipc::windows::send_daemon_request(request).map_err(|error| error.to_string())
}

#[cfg(not(any(unix, windows)))]
pub fn send_daemon_request(_request: IpcRequest) -> Result<IpcResponse, String> {
    Err("IPC client not enabled on this OS".to_string())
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
