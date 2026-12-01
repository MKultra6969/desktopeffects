//! Application state, messages and the update/subscription logic.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use de_core::config::{Config, FullscreenAction};
use de_core::ipc::{IpcRequest, IpcResponse};
use de_core::presets::PresetKind;
use de_core::types::{PaceMode, RuntimeStatus, SceneMode};
use iced::animation::Easing;
use iced::keyboard::{self, key};
use iced::time::Instant;
use iced::{Animation, Element, Subscription, Task, Theme, window};

use crate::ipc::send_daemon_request;
use crate::theme::{BAR_IN, BAR_OUT, SAVED_FLASH, SWITCH_DURATION, build_theme};
use crate::widgets::{switch, control_row};
#[cfg(target_os = "windows")]
use crate::win32::apply_dark_frame;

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
    /// The 800 ms "Сохранено" flash ended; only subscribed while `saved_flash` is set.
    SavedFlashElapsed,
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
pub(crate) struct PresetChoice(pub(crate) PresetKind);

impl std::fmt::Display for PresetChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.label())
    }
}

pub(crate) struct SettingsApp {
    pub(crate) tab: Tab,
    pub(crate) config: Config,
    pub(crate) status: RuntimeStatus,
    pub(crate) daemon_connected: bool,
    pub(crate) status_banner: String,
    pub(crate) blacklist_input: String,
    pub(crate) whitelist_input: String,
    pub(crate) open_window_classes: Vec<String>,
    /// Live config differs from `saved` after an edit in this window.
    pub(crate) dirty_unsaved: bool,
    /// Last state known to be in config.toml.
    pub(crate) saved: Config,
    pub(crate) bar_dismissed: bool,
    /// Openness of the floating save bar (true = shown).
    pub(crate) bar: Animation<bool>,
    /// Set by a successful save; the bar shows "Сохранено" until the next edit.
    pub(crate) saved_at: Option<Instant>,
    /// True for SAVED_FLASH after a save; drives a one-shot timer so the bar leaves on time.
    pub(crate) saved_flash: bool,
    pub(crate) switches: HashMap<String, Animation<bool>>,
    pub(crate) now: Instant,
    pub(crate) focus_rx: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl SettingsApp {
    pub(crate) fn boot(focus_rx: Arc<Mutex<mpsc::Receiver<()>>>) -> (Self, Task<Message>) {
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
            saved_flash: false,
            switches: HashMap::new(),
            now: Instant::now(),
            focus_rx,
        };

        (app, Task::none())
    }

    pub(crate) fn theme(&self) -> Theme {
        build_theme()
    }

    pub(crate) fn subscription(&self) -> Subscription<Message> {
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
            // One-shot: starts when the flag turns on, so the first tick is SAVED_FLASH later.
            if self.saved_flash {
                iced::time::every(SAVED_FLASH).map(|_| Message::SavedFlashElapsed)
            } else {
                Subscription::none()
            },
        ])
    }

    /// Applies the config live; with `persist` also writes config.toml (via the daemon or
    /// directly when it is not running).
    pub(crate) fn push_live_config(&mut self, persist: bool) {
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
            self.saved_flash = false;
        }
    }

    pub(crate) fn saved_flash_active(&self) -> bool {
        self.saved_flash
    }

    /// Starts the bar's slide in/out when its wanted visibility changes.
    pub(crate) fn sync_bar(&mut self) {
        let wanted = (self.dirty_unsaved && !self.bar_dismissed) || self.saved_flash_active();
        if self.bar.value() != wanted {
            let duration = if wanted { BAR_IN } else { BAR_OUT };
            self.bar = std::mem::replace(&mut self.bar, Animation::new(false))
                .duration(duration)
                .go(wanted, self.now);
        }
    }

    pub(crate) fn update(&mut self, message: Message) -> Task<Message> {
        self.now = Instant::now();
        let task = self.handle(message);
        self.sync_bar();
        task
    }

    pub(crate) fn handle(&mut self, message: Message) -> Task<Message> {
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
                    self.saved_flash = true;
                }
            }
            Message::SavedFlashElapsed => self.saved_flash = false,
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
    pub(crate) fn toggle_row<'a>(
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
    pub(crate) fn preset_reference(&self) -> Config {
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

    pub(crate) fn section_differs(&self, tab: Tab) -> bool {
        let mut reset = self.config.clone();
        copy_section(tab, &self.preset_reference(), &mut reset);
        reset != self.config
    }

    pub(crate) fn preset_modified(&self) -> bool {
        let reference = self.preset_reference();
        reference.snow != self.config.snow
            || reference.rain != self.config.rain
            || reference.atmosphere != self.config.atmosphere
            || reference.quality != self.config.quality
    }
}

/// Copies one tab's parameters from `from` into `to` (used by "Сбросить раздел").
pub(crate) fn copy_section(tab: Tab, from: &Config, to: &mut Config) {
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
pub(crate) fn wind_slider_pos(deg: f32) -> f32 {
    let d = deg.rem_euclid(360.0);
    if d <= 180.0 {
        180.0 - d
    } else if d < 270.0 {
        0.0
    } else {
        180.0
    }
}
