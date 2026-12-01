//! Native settings UI powered by `iced` (launched on demand via `--settings`).
//! Communicates with the background `desktopeffects` daemon over the local IPC socket
//! for live parameter updates, open-window picking, and real-time FPS telemetry.
//! Visual language follows `DESIGN.md` in the repository root.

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
use iced::alignment::Horizontal;
use iced::border::Radius;
use iced::font::Weight;
use iced::theme::Palette;
use iced::animation::Easing;
use iced::keyboard::{self, key};
use iced::time::Instant;
use iced::widget::{
    button, column, container, mouse_area, pick_list, row, rule, scrollable, slider, space,
    stack, svg, text, text_input,
};
use iced::{
    Alignment, Animation, Background, Border, Color, Element, Font, Length, Padding, Shadow,
    Size, Subscription, Task, Theme, Vector, mouse, window,
};

// ---------- Palette (DESIGN.md §1) ----------
const BG_WINDOW: Color = Color::from_rgb8(0x10, 0x13, 0x14);
const BG_SIDEBAR: Color = Color::from_rgb8(0x14, 0x19, 0x1B);
const BG_CARD: Color = Color::from_rgb8(0x19, 0x1F, 0x21);
const BG_CONTROL: Color = Color::from_rgb8(0x22, 0x29, 0x2C);
const BG_CONTROL_HOVER: Color = Color::from_rgb8(0x2B, 0x34, 0x38);
const BG_FLOATING_BAR: Color = Color::from_rgb8(0x1D, 0x25, 0x27);

const BORDER_SUBTLE: Color = Color::from_rgb8(0x26, 0x2E, 0x31);
const BORDER_DIVIDER: Color = Color::from_rgb8(0x20, 0x27, 0x2A);
const BORDER_STRONG: Color = Color::from_rgb8(0x34, 0x40, 0x44);

const ACCENT: Color = Color::from_rgb8(0x02, 0x5E, 0x5E);
const ACCENT_HOVER: Color = Color::from_rgb8(0x0B, 0x73, 0x73);
const ACCENT_BRIGHT: Color = Color::from_rgb8(0x26, 0x96, 0x96);
const ACCENT_SUBTLE: Color = Color::from_rgba8(0x02, 0x5E, 0x5E, 0.24);

const TEXT_PRIMARY: Color = Color::from_rgb8(0xEC, 0xF1, 0xF1);
const TEXT_SECONDARY: Color = Color::from_rgb8(0x9A, 0xA6, 0xA9);
const TEXT_MUTED: Color = Color::from_rgb8(0x6C, 0x78, 0x7B);
const TEXT_ON_ACCENT: Color = Color::from_rgb8(0xF2, 0xF7, 0xF7);
const KNOB_OFF: Color = Color::from_rgb8(0x8A, 0x96, 0x99);

const STATUS_ACTIVE: Color = Color::from_rgb8(0x2E, 0x9E, 0x76);
const STATUS_WARN: Color = Color::from_rgb8(0xC8, 0xA8, 0x6B);
const STATUS_DANGER: Color = Color::from_rgb8(0xC4, 0x80, 0x78);

const SEMIBOLD: Font = Font {
    weight: Weight::Semibold,
    ..Font::DEFAULT
};

const NO_SHADOW: Shadow = Shadow {
    color: Color::TRANSPARENT,
    offset: Vector::ZERO,
    blur_radius: 0.0,
};

const CARD_RADIUS: f32 = 10.0;
const CONTENT_MAX_WIDTH: f32 = 680.0;
const SIDEBAR_WIDTH: f32 = 216.0;
const SLIDER_WIDTH: f32 = 200.0;
const VALUE_WIDTH: f32 = 80.0;
/// Keeps the last card scrollable above the floating save bar.
const BAR_CLEARANCE: f32 = 84.0;

// Animation timings (DESIGN.md §8).
const BAR_IN: Duration = Duration::from_millis(170);
const BAR_OUT: Duration = Duration::from_millis(140);
const BAR_SLIDE: f32 = 16.0;
const SAVED_FLASH: Duration = Duration::from_millis(800);
const SWITCH_DURATION: Duration = Duration::from_millis(120);

fn build_theme() -> Theme {
    Theme::custom(
        "DesktopEffects",
        Palette {
            background: BG_WINDOW,
            text: TEXT_PRIMARY,
            primary: ACCENT,
            success: STATUS_ACTIVE,
            warning: STATUS_WARN,
            danger: STATUS_DANGER,
        },
    )
}

// ---------- Icons (Lucide, ISC — see assets/icons/LICENSE) ----------
mod icons {
    pub const OVERVIEW: &[u8] = include_bytes!("../../../assets/icons/sliders-horizontal.svg");
    pub const SNOW: &[u8] = include_bytes!("../../../assets/icons/snowflake.svg");
    pub const CURSOR: &[u8] = include_bytes!("../../../assets/icons/mouse-pointer-2.svg");
    pub const RAIN: &[u8] = include_bytes!("../../../assets/icons/cloud-rain.svg");
    pub const ATMOSPHERE: &[u8] = include_bytes!("../../../assets/icons/cloud-fog.svg");
    pub const PERFORMANCE: &[u8] = include_bytes!("../../../assets/icons/gauge.svg");
    pub const PAUSE: &[u8] = include_bytes!("../../../assets/icons/pause.svg");
    pub const PLAY: &[u8] = include_bytes!("../../../assets/icons/play.svg");
    pub const WIND: &[u8] = include_bytes!("../../../assets/icons/wind.svg");
    pub const RESET: &[u8] = include_bytes!("../../../assets/icons/rotate-ccw.svg");
    pub const CLOSE: &[u8] = include_bytes!("../../../assets/icons/x.svg");
    pub const CHECK: &[u8] = include_bytes!("../../../assets/icons/check.svg");
}

fn icon<'a>(bytes: &'static [u8], color: Color) -> Element<'a, Message> {
    svg(svg::Handle::from_memory(bytes))
        .width(16)
        .height(16)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

// ---------- Styles ----------

fn fill_style(bg: Color, border: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border,
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

fn nav_button_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active {
                ACCENT_SUBTLE
            } else if hovered {
                BG_CONTROL
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active || hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
            border: Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

fn segment_button_style(
    active: bool,
    enabled: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = enabled && matches!(status, button::Status::Hovered | button::Status::Pressed);
        let (bg, fg, border) = match (enabled, active) {
            (false, true) => (BG_CONTROL_HOVER, TEXT_MUTED, Color::TRANSPARENT),
            (false, false) => (Color::TRANSPARENT, TEXT_MUTED, Color::TRANSPARENT),
            (true, true) => (ACCENT_SUBTLE, TEXT_PRIMARY, ACCENT_BRIGHT),
            (true, false) if hovered => (BG_CONTROL_HOVER, TEXT_PRIMARY, Color::TRANSPARENT),
            (true, false) => (Color::TRANSPARENT, TEXT_SECONDARY, Color::TRANSPARENT),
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

/// Row inside a card; `first`/`last` keep the hover fill inside the card's rounded corners.
fn list_button_style(first: bool, last: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let r = CARD_RADIUS - 1.0;
        button::Style {
            background: Some(Background::Color(if hovered {
                BG_CONTROL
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
            Kind::Primary if disabled => (BG_CONTROL, TEXT_MUTED, Color::TRANSPARENT),
            Kind::Primary => (
                if hovered { ACCENT_HOVER } else { ACCENT },
                TEXT_ON_ACCENT,
                Color::TRANSPARENT,
            ),
            Kind::Secondary if disabled => (BG_CONTROL, TEXT_MUTED, BORDER_SUBTLE),
            Kind::Secondary => (
                if hovered { BG_CONTROL_HOVER } else { BG_CONTROL },
                TEXT_PRIMARY,
                BORDER_SUBTLE,
            ),
            Kind::Ghost if disabled => (Color::TRANSPARENT, TEXT_MUTED, Color::TRANSPARENT),
            Kind::Ghost => (
                if hovered { BG_CONTROL_HOVER } else { Color::TRANSPARENT },
                if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
                Color::TRANSPARENT,
            ),
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg,
            border: Border {
                color: border,
                width: 1.0,
                radius: 7.0.into(),
            },
            ..Default::default()
        }
    }
}

fn chip_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if hovered { BG_CONTROL_HOVER } else { BG_CONTROL })),
        text_color: if hovered { STATUS_DANGER } else { TEXT_PRIMARY },
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

fn slider_style(enabled: bool) -> impl Fn(&Theme, slider::Status) -> slider::Style {
    move |_theme: &Theme, status: slider::Status| {
        let active = enabled && matches!(status, slider::Status::Hovered | slider::Status::Dragged);
        slider::Style {
            rail: slider::Rail {
                backgrounds: (
                    Background::Color(if enabled { ACCENT_BRIGHT } else { BORDER_STRONG }),
                    Background::Color(if enabled { BORDER_STRONG } else { BG_CONTROL }),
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
                background: Background::Color(if enabled { TEXT_PRIMARY } else { KNOB_OFF }),
                border_width: if enabled { 0.0 } else { 1.0 },
                border_color: BG_CARD,
            },
        }
    }
}

fn styled_text_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT_BRIGHT,
        text_input::Status::Hovered => BORDER_STRONG,
        _ => BORDER_SUBTLE,
    };
    text_input::Style {
        background: Background::Color(BG_CONTROL),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 7.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: Color { a: 0.40, ..ACCENT_BRIGHT },
    }
}

fn pick_list_style(enabled: bool) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |_theme: &Theme, status: pick_list::Status| {
        let active = enabled
            && matches!(status, pick_list::Status::Hovered | pick_list::Status::Opened { .. });
        pick_list::Style {
            text_color: if enabled { TEXT_PRIMARY } else { TEXT_MUTED },
            placeholder_color: TEXT_MUTED,
            handle_color: if enabled { TEXT_SECONDARY } else { TEXT_MUTED },
            background: Background::Color(BG_CONTROL),
            border: Border {
                color: if active { BORDER_STRONG } else { BORDER_SUBTLE },
                width: 1.0,
                radius: 7.0.into(),
            },
        }
    }
}

fn styled_menu(_theme: &Theme) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(BG_CARD),
        border: Border {
            color: BORDER_STRONG,
            width: 1.0,
            radius: 7.0.into(),
        },
        text_color: TEXT_PRIMARY,
        selected_text_color: TEXT_PRIMARY,
        selected_background: Background::Color(ACCENT_SUBTLE),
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
            background: Background::Color(if is_hovered { BORDER_STRONG } else { BORDER_SUBTLE }),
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
            background: Background::Color(BG_CARD),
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

fn rule_style(color: Color) -> impl Fn(&Theme) -> rule::Style {
    move |_theme: &Theme| rule::Style {
        color,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

fn divider<'a>() -> Element<'a, Message> {
    rule::horizontal(1).style(rule_style(BORDER_DIVIDER)).into()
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
    ResetSection,
    DiscardChanges,
    DismissBar,
    WindowOpened(window::Id),
    /// Emitted by dimmed (inactive) controls.
    Noop,
    /// Animation tick; only subscribed while something is animating.
    Frame(Instant),
    Key(keyboard::Event),
    /// A switch was clicked: animate `key` towards `on`, then apply `then`.
    Switch {
        key: String,
        on: bool,
        then: Box<Message>,
    },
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
    /// Live config differs from `saved` after an edit in this window.
    dirty_unsaved: bool,
    /// Last state known to be in config.toml.
    saved: Config,
    bar_dismissed: bool,
    /// Openness of the floating save bar (true = shown).
    bar: Animation<bool>,
    /// Set by a successful save; the bar shows "Сохранено" until the next edit.
    saved_at: Option<Instant>,
    switches: HashMap<String, Animation<bool>>,
    now: Instant,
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

        let mut saved = Config::load_or_default().unwrap_or_default();
        saved.validate();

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
            saved,
            bar_dismissed: false,
            bar: Animation::new(false).easing(Easing::EaseOutCubic),
            saved_at: None,
            switches: HashMap::new(),
            now: Instant::now(),
            focus_rx,
        };

        (app, Task::none())
    }

    fn theme(&self) -> Theme {
        build_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        let animating = self.bar.is_animating(self.now)
            || self.switches.values().any(|a| a.is_animating(self.now));
        Subscription::batch([
            iced::time::every(Duration::from_millis(450)).map(|_| Message::PollDaemon),
            window::open_events().map(Message::WindowOpened),
            keyboard::listen().map(Message::Key),
            // Frames only while animating: an idle window does not redraw.
            if animating {
                window::frames().map(Message::Frame)
            } else {
                Subscription::none()
            },
        ])
    }

    /// Applies the config live; with `persist` also writes config.toml (via the daemon or
    /// directly when it is not running).
    fn push_live_config(&mut self, persist: bool) {
        self.config.validate();
        let reply = send_daemon_request(IpcRequest::UpdateConfig {
            config: Box::new(self.config.clone()),
            persist,
        });
        self.daemon_connected = reply.is_ok();
        self.status_banner.clear();
        match reply {
            Ok(IpcResponse::Ok) if persist => self.saved = self.config.clone(),
            Ok(IpcResponse::Error(err)) => {
                self.status_banner = format!("Не удалось применить: {err}");
            }
            Ok(_) => {}
            Err(_) if persist => match self.config.save() {
                Ok(_) => self.saved = self.config.clone(),
                Err(err) => self.status_banner = format!("Не удалось сохранить: {err}"),
            },
            Err(_) => {}
        }
        self.dirty_unsaved = self.config != self.saved;
        if !persist {
            self.bar_dismissed = false;
            self.saved_at = None;
        }
    }

    fn saved_flash_active(&self) -> bool {
        self.saved_at
            .is_some_and(|at| self.now.saturating_duration_since(at) < SAVED_FLASH)
    }

    /// Starts the bar's slide in/out when its wanted visibility changes.
    fn sync_bar(&mut self) {
        let wanted = (self.dirty_unsaved && !self.bar_dismissed) || self.saved_flash_active();
        if self.bar.value() != wanted {
            let duration = if wanted { BAR_IN } else { BAR_OUT };
            self.bar = std::mem::replace(&mut self.bar, Animation::new(false))
                .duration(duration)
                .go(wanted, self.now);
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        self.now = Instant::now();
        let task = self.handle(message);
        self.sync_bar();
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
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
                // A preset is applied clean: effect parameters return to their defaults.
                self.config.active_preset = preset;
                self.config = self.preset_reference();
                self.push_live_config(false);
            }
            Message::ResetSection => {
                let reference = self.preset_reference();
                copy_section(self.tab, &reference, &mut self.config);
                self.push_live_config(false);
            }
            Message::DiscardChanges => {
                if let Ok(mut disk_cfg) = Config::load_or_default() {
                    disk_cfg.validate();
                    self.saved = disk_cfg.clone();
                    self.config = disk_cfg;
                    self.push_live_config(false);
                }
            }
            Message::DismissBar => self.bar_dismissed = true,
            Message::WindowOpened(id) => {
                #[cfg(target_os = "windows")]
                return window::run(id, apply_dark_frame).discard();
                #[cfg(not(target_os = "windows"))]
                let _ = id;
            }
            Message::Noop => {}
            Message::Frame(at) => {
                self.now = at;
                self.switches.retain(|_, a| a.is_animating(at));
            }
            Message::Key(keyboard::Event::KeyPressed {
                key,
                physical_key,
                modifiers,
                ..
            }) => {
                let ctrl_s = modifiers.command()
                    && matches!(physical_key, key::Physical::Code(key::Code::KeyS));
                if ctrl_s && self.dirty_unsaved {
                    return self.handle(Message::SaveConfig);
                }
                if key == keyboard::Key::Named(key::Named::Escape) && self.dirty_unsaved {
                    self.bar_dismissed = true;
                }
            }
            Message::Key(_) => {}
            Message::Switch { key, on, then } => {
                let now = self.now;
                self.switches
                    .entry(key)
                    .or_insert_with(|| {
                        Animation::new(!on)
                            .duration(SWITCH_DURATION)
                            .easing(Easing::EaseOutCubic)
                    })
                    .go_mut(on, now);
                return self.handle(*then);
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
                if !self.dirty_unsaved && self.status_banner.is_empty() {
                    self.saved_at = Some(self.now);
                }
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


    /// Label + hint on the left, animated switch on the right. The label doubles as the
    /// animation key, so it must be unique across the window.
    fn toggle_row<'a>(
        &self,
        label: impl Into<String>,
        hint: impl Into<String>,
        value: bool,
        on_toggle: impl Fn(bool) -> Message + 'a,
        enabled: bool,
    ) -> Element<'a, Message> {
        let label = label.into();
        let pos = match self.switches.get(&label) {
            Some(anim) if anim.value() == value => anim.interpolate(0.0, 1.0, self.now),
            _ => f32::from(u8::from(value)),
        };
        let msg = enabled.then(|| Message::Switch {
            key: label.clone(),
            on: !value,
            then: Box::new(on_toggle(!value)),
        });
        control_row(label, hint, switch(pos, enabled, msg), enabled)
    }

    /// Config as the active preset would set it, with default effect parameters.
    fn preset_reference(&self) -> Config {
        let mut reference = self.config.clone();
        reference.snow = Default::default();
        reference.rain = Default::default();
        reference.atmosphere = Default::default();
        reference.apply_preset(if self.config.active_preset == PresetKind::Custom {
            PresetKind::Mid
        } else {
            self.config.active_preset
        });
        reference
    }

    fn section_differs(&self, tab: Tab) -> bool {
        let mut reset = self.config.clone();
        copy_section(tab, &self.preset_reference(), &mut reset);
        reset != self.config
    }

    fn preset_modified(&self) -> bool {
        let reference = self.preset_reference();
        reference.snow != self.config.snow
            || reference.rain != self.config.rain
            || reference.atmosphere != self.config.atmosphere
            || reference.quality != self.config.quality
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
            Tab::Atmosphere => ("Атмосфера", "Сосульки, иней, вьюга и освещение."),
            Tab::Performance => (
                "Производительность",
                "Частота кадров, правила для приложений, батарея и мониторы.",
            ),
        };

        let mut header = row![
            column![
                text(title).size(22).font(SEMIBOLD).color(TEXT_PRIMARY),
                text(subtitle).size(13).color(TEXT_SECONDARY),
            ]
            .spacing(4)
            .width(Length::Fill),
        ]
        .spacing(16)
        .align_y(Alignment::Center);
        if matches!(
            self.tab,
            Tab::SnowPhysics | Tab::DriftsAndInput | Tab::Rain | Tab::Atmosphere
        ) {
            let can_reset = self.section_differs(self.tab);
            header = header.push(icon_btn(
                icons::RESET,
                "Сбросить раздел",
                Kind::Ghost,
                can_reset.then_some(Message::ResetSection),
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

        let page = container(
            column![header, body]
                .spacing(24)
                .max_width(CONTENT_MAX_WIDTH),
        )
        .center_x(Length::Fill)
        .padding(Padding {
            top: 28.0,
            right: 24.0,
            bottom: BAR_CLEARANCE,
            left: 24.0,
        });

        // The bar floats above the content (stack layer), so showing it never moves the page.
        let mut workspace = stack![
            scrollable(page)
                .style(styled_scrollable)
                .height(Length::Fill)
        ];
        let openness: f32 = self.bar.interpolate(0.0, 1.0, self.now);
        if openness > 0.0 {
            workspace = workspace.push(
                container(
                    // Idle interaction keeps clicks on the bar from reaching the page below.
                    mouse_area(self.unsaved_bar(openness)).interaction(mouse::Interaction::Idle),
                )
                .center_x(Length::Fill)
                .align_bottom(Length::Fill)
                .padding(Padding {
                    top: 0.0,
                    right: 24.0,
                    bottom: 16.0 - BAR_SLIDE * (1.0 - openness),
                    left: 24.0,
                }),
            );
        }

        container(
            row![
                container(self.view_sidebar()).padding(Padding {
                    top: 8.0,
                    right: 0.0,
                    bottom: 8.0,
                    left: 8.0,
                }),
                workspace.width(Length::Fill),
            ]
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_WINDOW)),
            text_color: Some(TEXT_PRIMARY),
            ..Default::default()
        })
        .into()
    }

    fn unsaved_bar(&self, alpha: f32) -> Element<'_, Message> {
        let fade = move |c: Color| Color { a: c.a * alpha, ..c };
        let content = if self.saved_at.is_some() {
            row![
                icon(icons::CHECK, fade(ACCENT_BRIGHT)),
                text("Сохранено").size(13).color(fade(TEXT_PRIMARY)),
            ]
            .spacing(8)
            .height(30)
            .align_y(Alignment::Center)
        } else {
            let (message, color) = if self.status_banner.is_empty() {
                ("Есть несохранённые изменения".to_string(), TEXT_PRIMARY)
            } else {
                (self.status_banner.clone(), STATUS_WARN)
            };
            row![
                status_dot(fade(ACCENT_BRIGHT)),
                text(message).size(13).color(fade(color)).width(Length::Fill),
                button(text("Сбросить").size(13))
                    .on_press(Message::DiscardChanges)
                    .padding([7, 14])
                    .style(faded_button(Kind::Ghost, alpha)),
                button(text("Сохранить").size(13))
                    .on_press(Message::SaveConfig)
                    .padding([7, 14])
                    .style(faded_button(Kind::Primary, alpha)),
                button(icon(icons::CLOSE, fade(TEXT_SECONDARY)))
                    .on_press(Message::DismissBar)
                    .padding(6)
                    .style(faded_button(Kind::Ghost, alpha)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
        };
        let bar = container(content)
            .padding([10, 14])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(fade(BG_FLOATING_BAR))),
                border: Border {
                    color: fade(BORDER_STRONG),
                    width: 1.0,
                    radius: CARD_RADIUS.into(),
                },
                text_color: Some(fade(TEXT_PRIMARY)),
                ..Default::default()
            });
        soft_shadow(bar, alpha)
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
                STATUS_ACTIVE,
            )
        };

        let status = container(
            row![
                status_dot(dot),
                text(status_label).size(13).color(TEXT_SECONDARY),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([4, 10]);

        let nav = column![
            nav_item(icons::OVERVIEW, "Обзор", Tab::General, self.tab),
            nav_item(icons::SNOW, "Снегопад", Tab::SnowPhysics, self.tab),
            nav_item(icons::CURSOR, "Сугробы и курсор", Tab::DriftsAndInput, self.tab),
            nav_item(icons::RAIN, "Дождь", Tab::Rain, self.tab),
            nav_item(icons::ATMOSPHERE, "Атмосфера", Tab::Atmosphere, self.tab),
            nav_item(icons::PERFORMANCE, "Производительность", Tab::Performance, self.tab),
        ]
        .spacing(2);

        let controls = row![
            compact_btn(
                if self.status.paused { icons::PLAY } else { icons::PAUSE },
                if self.status.paused { "Продолжить" } else { "Пауза" },
                online.then_some(Message::TogglePaused),
            ),
            compact_btn(icons::WIND, "Порыв", online.then_some(Message::BlowAway)),
        ]
        .spacing(6);

        container(
            column![status, nav, space::vertical(), controls]
                .spacing(16)
                .padding(10),
        )
        .width(Length::Fixed(SIDEBAR_WIDTH))
        .height(Length::Fill)
        .style(fill_style(BG_SIDEBAR, BORDER_SUBTLE, 12.0))
        .into()
    }

    fn view_general(&self) -> Element<'_, Message> {
        let scene = &self.config.scene;
        let mode = segmented(
            vec![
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
            ],
            true,
        );

        let table = PresetTable::builtin();
        let modified = self.preset_modified();
        let last = PresetKind::BUILTINS.len() - 1;
        let mut presets = column![];
        for (i, &preset) in PresetKind::BUILTINS.iter().enumerate() {
            if i > 0 {
                presets = presets.push(divider());
            }
            presets =
                presets.push(self.preset_row(preset, table, i == 0, i == last, modified));
        }
        let mut quality = column![container(presets).style(card_style).width(Length::Fill)]
            .spacing(8);
        if self.config.active_preset == PresetKind::Custom {
            quality = quality.push(hint(
                "Сейчас используются свои настройки. Выберите профиль, чтобы вернуть готовые значения.",
            ));
        }

        let status_rows: Vec<Element<'_, Message>> = if !self.daemon_connected {
            vec![label_block(
                "Демон не запущен",
                "Сохранённые настройки применятся при следующем запуске.",
                true,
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
        .spacing(24)
        .into()
    }

    fn preset_row<'a>(
        &'a self,
        preset: PresetKind,
        table: &'a PresetTable,
        first: bool,
        last: bool,
        modified: bool,
    ) -> Element<'a, Message> {
        let active = self.config.active_preset == preset;
        let q = table.get(preset);
        let about = match preset {
            PresetKind::Pentium => "Слабые компьютеры",
            PresetKind::Low => "Ноутбуки и встроенная графика",
            PresetKind::Mid => "Баланс: иней и сосульки",
            PresetKind::High => "Мощные компьютеры, вьюга и оттенок",
            PresetKind::SuperMegaUltra => "Максимальное качество",
            PresetKind::Custom => "Свои настройки",
        };
        let fps = if q.target_max_fps == 0 {
            "без лимита FPS".to_string()
        } else {
            format!("{} FPS", q.target_max_fps)
        };
        let specs = format!(
            "{} частиц · {fps}",
            format_thousands(q.max_particles_per_monitor)
        );

        let mut name = row![
            text(preset.label())
                .size(14)
                .font(if active { SEMIBOLD } else { Font::DEFAULT })
                .color(TEXT_PRIMARY),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if active && modified {
            name = name.push(
                container(text("Изменён").size(11).color(TEXT_SECONDARY))
                    .padding([1, 6])
                    .style(fill_style(BG_CONTROL, BORDER_SUBTLE, 5.0)),
            );
        }

        button(
            row![
                radio_mark(active),
                column![name, text(about).size(12).color(TEXT_SECONDARY)]
                    .spacing(2)
                    .width(Length::Fill),
                text(specs).size(12).color(TEXT_SECONDARY),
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

    /// Banner shown on tabs whose effect is not part of the current scene.
    fn scene_off_banner(&self, snow: bool) -> Element<'_, Message> {
        let (title, enable, together) = if snow {
            (
                "Снег выключен",
                Message::SceneSelected(SceneMode::Snow),
                "Вместе с дождём",
            )
        } else {
            (
                "Дождь выключен",
                Message::SceneSelected(SceneMode::Rain),
                "Вместе со снегом",
            )
        };
        container(
            row![
                label_block(title, "Настройки ниже применятся, когда вы его включите.", true),
                btn("Включить", Kind::Primary, Some(enable)),
                btn(together, Kind::Secondary, Some(Message::MixToggled(true))),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .style(card_style)
        .width(Length::Fill)
        .into()
    }

    fn view_snow_physics(&self) -> Element<'_, Message> {
        let s = &self.config.snow;
        let on = self.config.scene.has_snow();
        let max = self.config.quality.max_particles_per_monitor as f32;
        let approx_particles = (max * s.intensity).round().clamp(0.0, max) as u32;
        let deg = s.wind_direction_deg;
        let near = |target: f32| {
            let d = (deg - target).rem_euclid(360.0);
            d.min(360.0 - d) < 22.5
        };

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(true));
        }
        page.push(group(
            "Снежинки",
            vec![
                slider_row(
                    "Интенсивность",
                    format!("≈{} частиц", format_thousands(approx_particles)),
                    format!("{:.2}×", s.intensity),
                    0.0..=2.0,
                    s.intensity,
                    0.02,
                    Message::IntensityChanged,
                    on,
                ),
                slider_row(
                    "Размер",
                    "",
                    format!("{:.1} px", s.flake_size_px),
                    1.5..=18.0,
                    s.flake_size_px,
                    0.2,
                    Message::FlakeSizeChanged,
                    on,
                ),
                slider_row(
                    "Непрозрачность",
                    "",
                    percent(s.opacity),
                    0.0..=1.0,
                    s.opacity,
                    0.02,
                    Message::OpacityChanged,
                    on,
                ),
                wide_slider(
                    "Форма",
                    percent(s.style_mix),
                    slider_widget(0.0..=1.0, s.style_mix, 0.02, Message::StyleMixChanged, on)
                        .width(Length::Fill),
                    scale_hints("Мягкие пятна", "Кристаллы"),
                    on,
                ),
            ],
        ))
        .push(group(
            "Ветер",
            vec![
                slider_row(
                    "Сила",
                    "",
                    format!("{:.0} px/с", s.wind_strength),
                    -150.0..=150.0,
                    s.wind_strength,
                    1.0,
                    Message::WindStrengthChanged,
                    on,
                ),
                slider_row(
                    "Порывистость",
                    "",
                    percent(s.gustiness),
                    0.0..=2.0,
                    s.gustiness,
                    0.05,
                    Message::GustinessChanged,
                    on,
                ),
                wide_slider(
                    "Направление",
                    format!("{deg:.0}° · {}", wind_compass(deg)),
                    slider_widget(
                        0.0..=180.0,
                        wind_slider_pos(deg),
                        1.0,
                        |p| Message::WindDirectionChanged(180.0 - p),
                        on,
                    )
                    .width(Length::Fill),
                    segmented(
                        vec![
                            ("Влево", near(180.0), Message::WindDirectionChanged(180.0)),
                            ("Влево-вниз", near(135.0), Message::WindDirectionChanged(135.0)),
                            ("Вниз", near(90.0), Message::WindDirectionChanged(90.0)),
                            ("Вправо-вниз", near(45.0), Message::WindDirectionChanged(45.0)),
                            ("Вправо", near(0.0), Message::WindDirectionChanged(0.0)),
                        ],
                        on,
                    ),
                    on,
                ),
            ],
        ))
        .into()
    }

    fn view_drifts_and_input(&self) -> Element<'_, Message> {
        let s = &self.config.snow;
        let on = self.config.scene.has_snow();

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(true));
        }
        page.push(group(
            "Накопление",
            vec![
                slider_row(
                    "Скорость накопления",
                    "",
                    format!("{:.2}×", s.accumulation_rate),
                    0.0..=2.5,
                    s.accumulation_rate,
                    0.05,
                    Message::AccumulationChanged,
                    on,
                ),
                slider_row(
                    "Максимальная высота",
                    "",
                    format!("{:.0} px", s.max_drift_height_px),
                    0.0..=80.0,
                    s.max_drift_height_px,
                    1.0,
                    Message::MaxDriftChanged,
                    on,
                ),
                slider_row(
                    "Осыпание с краёв",
                    "",
                    percent(s.avalanche_rate),
                    0.0..=2.0,
                    s.avalanche_rate,
                    0.05,
                    Message::AvalancheChanged,
                    on,
                ),
                slider_row(
                    "Таяние",
                    "",
                    percent(s.melt_rate),
                    0.0..=1.5,
                    s.melt_rate,
                    0.02,
                    Message::MeltRateChanged,
                    on,
                ),
            ],
        ))
        .push(group(
            "Курсор и окна",
            vec![
                slider_row(
                    "Радиус курсора",
                    "",
                    format!("{:.0} px", s.cursor_radius_px),
                    0.0..=250.0,
                    s.cursor_radius_px,
                    5.0,
                    Message::CursorRadiusChanged,
                    on,
                ),
                slider_row(
                    "Сила курсора",
                    "",
                    format!("{:.2}×", s.cursor_force),
                    0.0..=3.0,
                    s.cursor_force,
                    0.05,
                    Message::CursorForceChanged,
                    on,
                ),
                slider_row(
                    "Стряхивание окном",
                    "Сколько снега слетает при перемещении окна.",
                    format!("{:.2}×", s.window_shake_sensitivity),
                    0.0..=3.0,
                    s.window_shake_sensitivity,
                    0.05,
                    Message::ShakeSensitivityChanged,
                    on,
                ),
            ],
        ))
        .push(group(
            "Вид",
            vec![
                self.toggle_row(
                    "Скруглённые углы окон",
                    "Снег повторяет форму углов.",
                    s.rounded_corners,
                    Message::RoundedCornersToggled,
                    on,
                ),
                slider_row(
                    "Радиус скругления",
                    "",
                    format!("{:.0} px", s.corner_radius_px),
                    0.0..=18.0,
                    s.corner_radius_px,
                    1.0,
                    Message::CornerRadiusChanged,
                    on && s.rounded_corners,
                ),
                self.toggle_row(
                    "Блеск на сугробах",
                    "Редкие искры на гребнях.",
                    s.drift_sparkles,
                    Message::DriftSparklesToggled,
                    on,
                ),
                self.toggle_row(
                    "Тени в цвет обоев",
                    "Тени сугробов берут оттенок обоев.",
                    s.wallpaper_shadow_tint,
                    Message::WallpaperShadowTintToggled,
                    on,
                ),
            ],
        ))
        .into()
    }

    fn view_rain(&self) -> Element<'_, Message> {
        let r = &self.config.rain;
        let on = self.config.scene.has_rain();

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(false));
        }
        page.push(group(
            "Струи",
            vec![
                slider_row(
                    "Интенсивность",
                    "",
                    format!("{:.2}×", r.intensity),
                    0.0..=2.5,
                    r.intensity,
                    0.05,
                    Message::RainIntensityChanged,
                    on,
                ),
                slider_row(
                    "Размер капель",
                    "",
                    format!("{:.2}×", r.drop_size),
                    0.5..=2.2,
                    r.drop_size,
                    0.05,
                    Message::RainDropSizeChanged,
                    on,
                ),
                slider_row(
                    "Непрозрачность",
                    "",
                    percent(r.opacity),
                    0.0..=1.0,
                    r.opacity,
                    0.02,
                    Message::RainOpacityChanged,
                    on,
                ),
                slider_row(
                    "Снос ветром",
                    "",
                    format!("{:.1}×", r.wind_sensitivity),
                    0.0..=5.0,
                    r.wind_sensitivity,
                    0.1,
                    Message::RainWindSensitivityChanged,
                    on,
                ),
                slider_row(
                    "Дымка",
                    "Влажная пелена от ливня.",
                    percent(r.mist_intensity),
                    0.0..=1.0,
                    r.mist_intensity,
                    0.02,
                    Message::RainMistChanged,
                    on,
                ),
            ],
        ))
        .push(group(
            "Капли на окнах",
            vec![
                self.toggle_row(
                    "Стекающие капли",
                    "Капли бегут по окнам и сливаются друг с другом.",
                    r.glass_drops_enabled,
                    Message::RainGlassDropsToggled,
                    on,
                ),
                self.toggle_row(
                    "Брызги",
                    "Капли отскакивают от краёв окон и низа экрана.",
                    r.splashes_enabled,
                    Message::RainSplashesToggled,
                    on,
                ),
                self.toggle_row(
                    "Курсор стирает капли",
                    "Быстрое движение мыши сметает капли.",
                    r.cursor_wiper_enabled,
                    Message::RainCursorWiperToggled,
                    on,
                ),
            ],
        ))
        .into()
    }

    fn view_atmosphere(&self) -> Element<'_, Message> {
        let a = &self.config.atmosphere;

        column![
            group(
                "Сосульки",
                vec![
                    self.toggle_row(
                        "Сосульки на окнах",
                        "Ломаются при резком движении окна.",
                        a.icicles_enabled,
                        Message::IciclesToggled,
                        true,
                    ),
                    slider_row(
                        "Максимальная длина",
                        "",
                        format!("{:.0} px", a.icicle_max_length_px),
                        6.0..=110.0,
                        a.icicle_max_length_px,
                        1.0,
                        Message::IcicleLengthChanged,
                        a.icicles_enabled,
                    ),
                ],
            ),
            group(
                "Иней",
                vec![
                    self.toggle_row(
                        "Иней по краям экрана",
                        "",
                        a.frost_enabled,
                        Message::FrostToggled,
                        true,
                    ),
                    slider_row(
                        "Плотность",
                        "",
                        percent(a.frost_density),
                        0.0..=1.0,
                        a.frost_density,
                        0.02,
                        Message::FrostDensityChanged,
                        a.frost_enabled,
                    ),
                ],
            ),
            group(
                "Вьюга и освещение",
                vec![
                    slider_row(
                        "Вьюга",
                        "Снежная мгла поверх всего экрана.",
                        percent(a.fog_blizzard_intensity),
                        0.0..=1.0,
                        a.fog_blizzard_intensity,
                        0.02,
                        Message::FogIntensityChanged,
                        true,
                    ),
                    self.toggle_row(
                        "Оттенок по времени суток",
                        "Теплее на рассвете и закате, холоднее ночью.",
                        a.time_of_day_tint,
                        Message::TimeOfDayToggled,
                        true,
                    ),
                ],
            ),
        ]
        .spacing(24)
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
            stacked(
                label_block("Режим", pace_hint, true),
                segmented(
                    vec![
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
                    ],
                    true,
                ),
            ),
            stacked(
                label_block("Ограничение FPS", "", true),
                fps_segments(p.fps_cap, Message::FpsCapChanged, ("Без лимита", 0), true, true),
            ),
        ];

        let reduce_fps = match p.fullscreen_action {
            FullscreenAction::ReduceFps(fps) => fps,
            _ => 15,
        };
        let fullscreen: Vec<Element<'_, Message>> = vec![
            stacked(
                label_block("Когда приложение развёрнуто на весь экран", "", true),
                segmented(
                    vec![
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
                    ],
                    true,
                ),
            ),
            slider_row(
                "FPS в полноэкранном режиме",
                "",
                format!("{reduce_fps} FPS"),
                5.0..=60.0,
                reduce_fps as f32,
                1.0,
                |v| Message::FullscreenReduceFpsChanged(v.round() as u32),
                fs_choice == FullscreenChoice::ReduceFps,
            ),
            list_editor(
                "Исключения",
                "Для этих приложений эффект не останавливается.",
                "Класс окна, например mpv",
                &self.blacklist_input,
                Message::BlacklistInputChanged,
                Message::AddBlacklistEntry,
                &p.fullscreen_blacklist,
                Message::RemoveBlacklistEntry,
            ),
            list_editor(
                "Всегда ставить на паузу",
                "Например, игры в окне без рамки, которые не считаются полноэкранными.",
                "Класс окна, например steam_app_1234",
                &self.whitelist_input,
                Message::WhitelistInputChanged,
                Message::AddWhitelistEntry,
                &p.fullscreen_whitelist,
                Message::RemoveWhitelistEntry,
            ),
            self.open_windows_picker(),
        ];

        let saver = p.battery_saver_enabled;
        let presets: Vec<PresetChoice> =
            PresetKind::BUILTINS.iter().copied().map(PresetChoice).collect();
        let battery: Vec<Element<'_, Message>> = vec![
            self.toggle_row(
                "Экономить заряд",
                "На батарее переключаться на более лёгкий профиль.",
                saver,
                Message::BatterySaverToggled,
                true,
            ),
            control_row(
                "Профиль на батарее",
                "",
                pick_list(presets, Some(PresetChoice(p.battery_preset)), move |c| {
                    if saver {
                        Message::BatteryPresetSelected(c.0)
                    } else {
                        Message::Noop
                    }
                })
                .style(pick_list_style(saver))
                .menu_style(styled_menu)
                .text_size(13)
                .padding([6, 12]),
                saver,
            ),
            self.toggle_row(
                "Уведомлять о переключении",
                "",
                p.battery_notify,
                Message::BatteryNotifyToggled,
                saver,
            ),
        ];

        column![
            group("Частота кадров", frame_rate),
            group("Полноэкранные приложения", fullscreen),
            group(
                "Система",
                vec![
                    self.toggle_row(
                        "Показывать на скриншотах и записи экрана",
                        "Работает в KWin и Windows.",
                        p.show_in_screenshots,
                        Message::ShowInScreenshotsToggled,
                        true,
                    ),
                    self.toggle_row(
                        "Пауза при блокировке экрана",
                        "",
                        p.pause_on_screen_lock,
                        Message::PauseOnScreenLockToggled,
                        true,
                    ),
                ],
            ),
            group("Батарея", battery),
            group("Мониторы", self.monitor_rows()),
        ]
        .spacing(24)
        .into()
    }

    fn open_windows_picker(&self) -> Element<'_, Message> {
        let mut col = column![
            row![
                label_block(
                    "Открытые окна",
                    "Добавьте приложение в один из списков выше.",
                    true,
                ),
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
            rows.push(stacked(
                self.toggle_row(
                    name,
                    about,
                    enabled,
                    move |v| Message::MonitorToggled(toggle_name.clone(), v),
                    true,
                ),
                fps_segments(
                    fps_override,
                    move |v| Message::MonitorFpsCapChanged(fps_name.clone(), v),
                    ("Как везде", 0),
                    false,
                    enabled,
                ),
            ));
        }
        rows
    }
}

/// Copies one tab's parameters from `from` into `to` (used by "Сбросить раздел").
fn copy_section(tab: Tab, from: &Config, to: &mut Config) {
    let (f, t) = (&from.snow, &mut to.snow);
    match tab {
        Tab::SnowPhysics => {
            t.intensity = f.intensity;
            t.flake_size_px = f.flake_size_px;
            t.style_mix = f.style_mix;
            t.opacity = f.opacity;
            t.wind_strength = f.wind_strength;
            t.wind_direction_deg = f.wind_direction_deg;
            t.gustiness = f.gustiness;
        }
        Tab::DriftsAndInput => {
            t.accumulation_rate = f.accumulation_rate;
            t.max_drift_height_px = f.max_drift_height_px;
            t.avalanche_rate = f.avalanche_rate;
            t.melt_rate = f.melt_rate;
            t.cursor_radius_px = f.cursor_radius_px;
            t.cursor_force = f.cursor_force;
            t.window_shake_sensitivity = f.window_shake_sensitivity;
            t.rounded_corners = f.rounded_corners;
            t.corner_radius_px = f.corner_radius_px;
            t.drift_sparkles = f.drift_sparkles;
            t.wallpaper_shadow_tint = f.wallpaper_shadow_tint;
        }
        Tab::Rain => to.rain = from.rain.clone(),
        Tab::Atmosphere => {
            to.atmosphere = from.atmosphere.clone();
            to.quality = from.quality.clone();
        }
        Tab::General | Tab::Performance => {}
    }
}

/// Slider position for a wind angle: left end = blowing left (180°), centre = down (90°),
/// right end = blowing right (0°). Upward angles clamp to the nearest side.
fn wind_slider_pos(deg: f32) -> f32 {
    let d = deg.rem_euclid(360.0);
    if d <= 180.0 {
        180.0 - d
    } else if d < 270.0 {
        0.0
    } else {
        180.0
    }
}

#[cfg(target_os = "windows")]
fn apply_dark_frame(window: &dyn window::Window) {
    use iced::window::raw_window_handle::RawWindowHandle;

    #[link(name = "dwmapi", kind = "raw-dylib")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const u32, size: u32) -> i32;
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    // COLORREF is 0x00BBGGRR.
    let colorref = |c: Color| {
        let [r, g, b, _] = c.into_rgba8();
        u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
    };

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get();
    for (attr, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, 1),
        (DWMWA_CAPTION_COLOR, colorref(BG_WINDOW)),
        (DWMWA_BORDER_COLOR, colorref(BORDER_SUBTLE)),
    ] {
        // Older Windows 10 builds reject 34/35; the HRESULT is ignored on purpose.
        // SAFETY: `hwnd` is the live window handed to us by iced; `value` outlives the call.
        let _ = unsafe { DwmSetWindowAttribute(hwnd, attr, &value, 4) };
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

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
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

fn card_style(theme: &Theme) -> container::Style {
    fill_style(BG_CARD, BORDER_SUBTLE, CARD_RADIUS)(theme)
}

fn status_dot<'a>(color: Color) -> Element<'a, Message> {
    container(space::horizontal().width(8).height(8))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

fn nav_item<'a>(
    glyph: &'static [u8],
    label: &'a str,
    tab: Tab,
    current: Tab,
) -> Element<'a, Message> {
    let active = tab == current;
    button(
        row![
            icon(glyph, if active { ACCENT_BRIGHT } else { TEXT_SECONDARY }),
            text(label).size(14),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .on_press(Message::SelectTab(tab))
    .padding([8, 10])
    .width(Length::Fill)
    .style(nav_button_style(active))
    .into()
}

/// Drawn radio indicator; text glyphs (●/○) render at uneven widths across fonts.
fn radio_mark<'a>(active: bool) -> Element<'a, Message> {
    let dot = container(space::horizontal().width(6).height(6)).style(move |_| {
        container::Style {
            background: active.then_some(Background::Color(ACCENT_BRIGHT)),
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
            border: Border {
                color: if active { ACCENT_BRIGHT } else { BORDER_STRONG },
                width: if active { 2.0 } else { 1.5 },
                radius: 999.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Compact switch drawn from containers; `pos` is 0.0 (off) ..= 1.0 (on), animated by caller.
fn switch<'a>(pos: f32, enabled: bool, msg: Option<Message>) -> Element<'a, Message> {
    const WIDTH: f32 = 36.0;
    const HEIGHT: f32 = 20.0;
    const KNOB: f32 = 14.0;
    const INSET: f32 = 2.0;
    let (track, border, knob) = if enabled {
        (
            mix(BG_CONTROL, ACCENT, pos),
            mix(BORDER_STRONG, ACCENT, pos),
            mix(KNOB_OFF, TEXT_PRIMARY, pos),
        )
    } else {
        (
            mix(BG_CONTROL, Color { a: 0.45, ..ACCENT }, pos),
            mix(BORDER_SUBTLE, Color::TRANSPARENT, pos),
            TEXT_MUTED,
        )
    };
    // 1px border + inset on each side.
    let travel = WIDTH - 2.0 * (INSET + 1.0) - KNOB;
    let knob = container(space::horizontal().width(KNOB).height(KNOB)).style(move |_| {
        container::Style {
            background: Some(Background::Color(knob)),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    });
    let track = container(row![space::horizontal().width(travel * pos), knob])
        .padding(INSET + 1.0)
        .width(WIDTH)
        .height(HEIGHT)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(track)),
            border: Border {
                color: border,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..Default::default()
        });
    button(track)
        .on_press_maybe(msg)
        .padding(0)
        .style(|_, _| button::Style::default())
        .into()
}

/// Stepped drop shadow (rgba 0,0,0 ≈0.45 at the edge, offset down) built from nested quads.
/// A blurred `Shadow` here got painted over the bar by tiny-skia's partial redraws.
fn soft_shadow<'a>(content: impl Into<Element<'a, Message>>, alpha: f32) -> Element<'a, Message> {
    let mut el: Element<'a, Message> = content.into();
    for ring in 1..=3u8 {
        let grow = f32::from(ring);
        el = container(el)
            .padding(Padding {
                top: 0.0,
                right: 2.0,
                bottom: 3.0,
                left: 2.0,
            })
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    0.0,
                    0.0,
                    0.0,
                    0.15 * alpha,
                ))),
                border: Border {
                    radius: (CARD_RADIUS + 2.0 * grow).into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into();
    }
    container(el)
        .width(Length::Fill)
        .max_width(CONTENT_MAX_WIDTH + 12.0)
        .into()
}

fn faded_button(kind: Kind, alpha: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme: &Theme, status: button::Status| {
        let mut style = action_button_style(kind)(theme, status);
        let fade = |c: Color| Color { a: c.a * alpha, ..c };
        if let Some(Background::Color(c)) = style.background {
            style.background = Some(Background::Color(fade(c)));
        }
        style.text_color = fade(style.text_color);
        style.border.color = fade(style.border.color);
        style
    }
}

fn btn<'a>(label: &'a str, kind: Kind, msg: Option<Message>) -> button::Button<'a, Message> {
    button(text(label).size(13))
        .on_press_maybe(msg)
        .padding([7, 14])
        .style(action_button_style(kind))
}

fn icon_btn<'a>(
    glyph: &'static [u8],
    label: &'a str,
    kind: Kind,
    msg: Option<Message>,
) -> Element<'a, Message> {
    let color = if msg.is_some() { TEXT_SECONDARY } else { TEXT_MUTED };
    button(
        row![icon(glyph, color), text(label).size(13)]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .on_press_maybe(msg)
    .padding([6, 10])
    .style(action_button_style(kind))
    .into()
}

fn compact_btn<'a>(glyph: &'static [u8], label: &'a str, msg: Option<Message>) -> Element<'a, Message> {
    let color = if msg.is_some() { TEXT_SECONDARY } else { TEXT_MUTED };
    button(
        container(
            row![
                icon(glyph, color),
                text(label).size(12).wrapping(iced::widget::text::Wrapping::None),
            ]
            .spacing(4)
                .align_y(Alignment::Center),
        )
        .center_x(Length::Fill),
    )
    .on_press_maybe(msg)
    .padding([7, 2])
    .width(Length::Fill)
    .style(action_button_style(Kind::Secondary))
    .into()
}

fn small_btn<'a>(label: &'a str, msg: Message) -> Element<'a, Message> {
    button(text(label).size(12))
        .on_press(msg)
        .padding([4, 10])
        .style(action_button_style(Kind::Ghost))
        .into()
}

/// Segmented control with 1px dividers; disabled segments stay visible but inert.
fn segmented<'a>(items: Vec<(&'a str, bool, Message)>, enabled: bool) -> Element<'a, Message> {
    let mut r = row![].align_y(Alignment::Center);
    for (i, (label, active, msg)) in items.into_iter().enumerate() {
        if i > 0 {
            r = r.push(
                container(rule::vertical(1).style(rule_style(BORDER_STRONG))).height(16),
            );
        }
        r = r.push(
            button(text(label).size(13).width(Length::Fill).center())
                .on_press_maybe(enabled.then_some(msg))
                .padding([6, 6])
                .width(Length::Fill)
                .style(segment_button_style(active, enabled)),
        );
    }
    container(r)
        .padding(3)
        .style(fill_style(BG_CONTROL, BORDER_SUBTLE, 8.0))
        .width(Length::Fill)
        .into()
}

fn fps_segments<'a>(
    current: u32,
    on_select: impl Fn(u32) -> Message + 'a,
    special: (&'a str, u32),
    special_last: bool,
    enabled: bool,
) -> Element<'a, Message> {
    let mut items: Vec<(&'a str, bool, Message)> = [("30", 30), ("60", 60), ("120", 120), ("144", 144)]
        .into_iter()
        .map(|(label, fps)| (label, current == fps, on_select(fps)))
        .collect();
    let (label, value) = special;
    let item = (label, current == value, on_select(value));
    if special_last {
        items.push(item);
    } else {
        items.insert(0, item);
    }
    segmented(items, enabled)
}

fn titled<'a>(title: &'a str, body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![
        text(title).size(13).font(SEMIBOLD).color(TEXT_SECONDARY),
        body.into(),
    ]
    .spacing(8)
    .into()
}

/// A titled card: one setting per row, rows split by hairlines.
fn group<'a>(title: &'a str, items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut list = column![];
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            list = list.push(divider());
        }
        list = list.push(container(item).padding([12, 16]).width(Length::Fill));
    }
    titled(title, container(list).style(card_style).width(Length::Fill))
}

fn hint<'a>(content: &'a str) -> Element<'a, Message> {
    text(content).size(12).color(TEXT_SECONDARY).into()
}

fn label_block<'a>(
    label: impl Into<String>,
    hint: impl Into<String>,
    enabled: bool,
) -> Element<'a, Message> {
    let hint = hint.into();
    let mut col = column![
        text(label.into())
            .size(14)
            .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED })
    ]
    .spacing(2)
    .width(Length::Fill);
    if !hint.is_empty() {
        col = col.push(
            text(hint)
                .size(12)
                .color(if enabled { TEXT_SECONDARY } else { TEXT_MUTED }),
        );
    }
    col.into()
}

fn stacked<'a>(
    top: impl Into<Element<'a, Message>>,
    bottom: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    column![top.into(), bottom.into()].spacing(10).into()
}

fn control_row<'a>(
    label: impl Into<String>,
    hint: impl Into<String>,
    control: impl Into<Element<'a, Message>>,
    enabled: bool,
) -> Element<'a, Message> {
    row![label_block(label, hint, enabled), control.into()]
        .spacing(16)
        .align_y(Alignment::Center)
        .into()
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
        text(left).size(12).color(TEXT_SECONDARY),
        space::horizontal(),
        text(right).size(12).color(TEXT_SECONDARY),
    ]
    .into()
}

/// Inert sliders still render (dimmed) and route changes to `Noop`.
fn slider_widget<'a>(
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
    enabled: bool,
) -> iced::widget::Slider<'a, f32, Message> {
    slider(range, value, move |v| {
        if enabled { on_change(v) } else { Message::Noop }
    })
    .step(step)
    .style(slider_style(enabled))
}

fn value_text<'a>(value: String, enabled: bool) -> iced::widget::Text<'a> {
    text(value)
        .size(13)
        .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED })
}

/// One-line slider: label (fills, wraps) · slider (fixed) · value (fixed, right-aligned).
#[allow(clippy::too_many_arguments)]
fn slider_row<'a>(
    label: &'a str,
    hint: impl Into<String>,
    value_label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
    enabled: bool,
) -> Element<'a, Message> {
    row![
        label_block(label, hint, enabled),
        row![
            slider_widget(range, value, step, on_change, enabled).width(SLIDER_WIDTH),
            value_text(value_label, enabled)
                .width(VALUE_WIDTH)
                .align_x(Horizontal::Right),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    ]
    .spacing(16)
    .align_y(Alignment::Center)
    .into()
}

/// Two-line slider for scales with end labels or preset buttons underneath.
fn wide_slider<'a>(
    label: &'a str,
    value_label: String,
    slider: impl Into<Element<'a, Message>>,
    below: Element<'a, Message>,
    enabled: bool,
) -> Element<'a, Message> {
    column![
        row![
            label_block(label, "", enabled),
            value_text(value_label, enabled),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
        slider.into(),
        below,
    ]
    .spacing(8)
    .into()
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
        label_block(label, hint_text, true),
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
        size: Size::new(960.0, 680.0),
        min_size: Some(Size::new(820.0, 560.0)),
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
            saved: Config::default(),
            bar_dismissed: false,
            bar: Animation::new(false),
            saved_at: None,
            switches: HashMap::new(),
            now: Instant::now(),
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

    fn offline_app() -> SettingsApp {
        let (_tx, rx) = mpsc::channel();
        SettingsApp {
            tab: Tab::SnowPhysics,
            config: Config::default(),
            status: RuntimeStatus::default(),
            daemon_connected: false,
            status_banner: String::new(),
            blacklist_input: String::new(),
            whitelist_input: String::new(),
            open_window_classes: vec![],
            dirty_unsaved: false,
            saved: Config::default(),
            bar_dismissed: false,
            bar: Animation::new(false),
            saved_at: None,
            switches: HashMap::new(),
            now: Instant::now(),
            focus_rx: Arc::new(Mutex::new(rx)),
        }
    }

    #[test]
    fn unsaved_bar_tracks_difference_from_saved_config() {
        let mut app = offline_app();
        let _ = app.update(Message::IntensityChanged(1.5));
        assert!(app.dirty_unsaved);
        let _ = app.update(Message::DismissBar);
        assert!(app.bar_dismissed);
        // Any further edit brings the bar back; returning to the saved value hides it.
        let _ = app.update(Message::IntensityChanged(1.0));
        assert!(!app.bar_dismissed);
        assert!(!app.dirty_unsaved);
    }

    #[test]
    fn reset_section_only_touches_current_tab() {
        let mut app = offline_app();
        let _ = app.update(Message::IntensityChanged(1.7));
        let _ = app.update(Message::AccumulationChanged(2.0));
        assert!(app.section_differs(Tab::SnowPhysics));
        assert!(app.preset_modified());

        let _ = app.update(Message::ResetSection);
        assert!((app.config.snow.intensity - 1.0).abs() < 1e-4);
        assert!((app.config.snow.accumulation_rate - 2.0).abs() < 1e-4);
        assert!(!app.section_differs(Tab::SnowPhysics));
        assert!(app.section_differs(Tab::DriftsAndInput));
    }

    #[test]
    fn modified_badge_clears_on_clean_preset() {
        let mut app = offline_app();
        assert!(!app.preset_modified());
        let _ = app.update(Message::IntensityChanged(1.4));
        assert!(app.preset_modified());
        let _ = app.update(Message::ApplyPreset(PresetKind::High));
        assert_eq!(app.config.active_preset, PresetKind::High);
        assert!(!app.preset_modified());
    }

    #[test]
    fn switch_click_applies_value_and_starts_animation() {
        let mut app = offline_app();
        let _ = app.update(Message::Switch {
            key: "Блеск на сугробах".to_string(),
            on: false,
            then: Box::new(Message::DriftSparklesToggled(false)),
        });
        assert!(!app.config.snow.drift_sparkles);
        assert!(app.switches["Блеск на сугробах"].is_animating(app.now));
    }

    #[test]
    fn wind_slider_runs_left_down_right() {
        assert_eq!(wind_slider_pos(180.0), 0.0);
        assert_eq!(wind_slider_pos(90.0), 90.0);
        assert_eq!(wind_slider_pos(0.0), 180.0);
        assert_eq!(wind_slider_pos(350.0), 180.0);
        assert_eq!(wind_slider_pos(200.0), 0.0);
    }
}
