//! Application state, messages and the update/subscription logic.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime};

use de_core::config::{
    AtmosphereConfig, AudioConfig, ClickEffectsConfig, CondensationConfig, Config,
    FullscreenAction, GarlandConfig, LiquidGlassConfig, RainConfig, SnowConfig,
};
use de_core::ipc::{IpcRequest, IpcResponse};
use de_core::presets::PresetKind;
use de_core::types::{
    BackdropStatus, ClickEffectStyle, CondensationZone, DesktopIceStyle, GarlandMode,
    GarlandPalette, Language, LiquidGlassMode, MonitorInfo, PaceMode, RainDropSurface,
    RuntimeStatus, SceneMode, SnowShape, SnowStyle, UpdateStatus,
};
use de_core::update::UpdateInfo;
use iced::animation::Easing;
use iced::keyboard::{self, key};
use iced::time::Instant;
use iced::{Animation, Element, Subscription, Task, Theme, window};

use crate::ipc::{self, LIVE_INTERVAL};
use crate::theme::{BAR_IN, BAR_OUT, SAVED_FLASH, SWITCH_DURATION, build_theme};
use crate::widgets::{control_row, switch};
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
    Effects,
    Performance,
}

/// Stable identity of an animated switch (labels can repeat or change).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SwitchId {
    RoundedCorners,
    DriftSparkles,
    WallpaperTint,
    RainGlassDrops,
    RainSplashes,
    RainCursorWiper,
    Condensation,
    CondensationDrips,
    Icicles,
    WindowIcicles,
    IcicleDrops,
    Frost,
    DesktopIce,
    DesktopIceOnlyWinter,
    DeepFrost,
    FrostMelt,
    TimeOfDay,
    LiveWeather,
    Snowballs,
    Garland,
    GarlandSnow,
    ClickEffects,
    Audio,
    ShowInScreenshots,
    PauseOnScreenLock,
    Autostart,
    AutoUpdate,
    BatterySaver,
    BatteryNotify,
    Monitor(String),
}

#[derive(Debug, Clone)]
pub enum Message {
    SelectTab(Tab),
    LanguageSelected(Language),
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
    /// A switch was clicked: animate `id` towards `on`, then apply `then`.
    Switch {
        id: SwitchId,
        on: bool,
        then: Box<Message>,
    },
    TogglePaused,
    BlowAway,
    SaveConfig,
    /// The window's close button was pressed (`exit_on_close_request` is off).
    CloseRequested(window::Id),
    /// Unsaved-changes bar: save, then close once the save succeeded.
    SaveAndClose,
    /// Unsaved-changes bar: close and discard the edits.
    CloseWithoutSaving,
    /// Unsaved-changes bar: back to the normal bar (also Esc).
    CancelClose,
    /// The 800 ms "Сохранено" flash ended; only subscribed while `saved_flash` is set.
    SavedFlashElapsed,
    // Scene selection & mixing
    SceneSelected(SceneMode),
    MixToggled(bool),
    // Snowfall & wind
    SnowStyleChanged(SnowStyle),
    SnowShapeChanged(SnowShape),
    LiveWeatherToggled(bool),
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
    SnowballsToggled(bool),
    // Rain & liquid glass
    RainIntensityChanged(f32),
    RainDropSizeChanged(f32),
    RainOpacityChanged(f32),
    RainWindStrengthChanged(f32),
    RainWindDirectionChanged(f32),
    RainGustinessChanged(f32),
    RainDropSurfaceChanged(RainDropSurface),
    RainGlassDensityChanged(f32),
    RainGlassDropsToggled(bool),
    RainSplashesToggled(bool),
    RainCursorWiperToggled(bool),
    RainMistChanged(f32),
    // Condensation
    CondensationToggled(bool),
    CondensationZoneChanged(CondensationZone),
    CondensationDensityChanged(f32),
    CondensationBuildupChanged(f32),
    CondensationRefogChanged(f32),
    CondensationWipeRadiusChanged(f32),
    CondensationDripsToggled(bool),
    ClearCondensation,
    // Liquid glass
    LiquidGlassModeChanged(LiquidGlassMode),
    LiquidGlassRefractionChanged(f32),
    LiquidGlassBlurChanged(f32),
    LiquidGlassDispersionChanged(f32),
    LiquidGlassCausticsChanged(f32),
    LiquidGlassCaptureFpsChanged(u32),
    // Atmosphere
    IciclesToggled(bool),
    WindowIciclesToggled(bool),
    IcicleDropsToggled(bool),
    IcicleLengthChanged(f32),
    DropAllIcicles,
    RegrowAllIcicles,
    FrostToggled(bool),
    DesktopIceToggled(bool),
    DesktopIceStyleChanged(DesktopIceStyle),
    DesktopIceIntensityChanged(f32),
    DesktopIceRefreezeChanged(f32),
    DesktopIceOnlyWinterToggled(bool),
    ResetDesktopIce,
    DeepFrostToggled(bool),
    FrostMeltToggled(bool),
    FrostDensityChanged(f32),
    FogIntensityChanged(f32),
    TimeOfDayToggled(bool),
    // Garland, click effects, audio
    GarlandToggled(bool),
    GarlandPaletteChanged(GarlandPalette),
    GarlandModeChanged(GarlandMode),
    GarlandSnowToggled(bool),
    GarlandOpacityChanged(f32),
    ClickEffectsToggled(bool),
    ClickStyleChanged(ClickEffectStyle),
    ClickScaleChanged(f32),
    AudioToggled(bool),
    AudioVolumeChanged(f32),
    AudioDeviceSelected(Option<String>),
    // Performance & rules
    PaceModeSelected(PaceMode),
    ShowInScreenshotsToggled(bool),
    PauseOnScreenLockToggled(bool),
    AutostartToggled(bool),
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
    /// Answer to a background IPC request started by `ipc::request`.
    IpcReply(IpcOp, Result<IpcResponse, String>),
    /// Live-update rate limit elapsed; `drive_live` decides whether to send.
    FlushLive,
    // Updates
    AutoUpdateToggled(bool),
    CheckForUpdates,
    InstallUpdate,
    LocalUpdateCheckDone(Result<UpdateInfo, String>),
    LocalUpdateInstallDone(Result<String, String>),
    OpenReleasePage(String),
    QuitDaemon,
}

/// Which request an `IpcReply` answers.
#[derive(Debug, Clone)]
pub enum IpcOp {
    Poll,
    Live,
    Save(Box<Config>),
    TogglePause,
    BlowAway,
    EffectAction,
    OpenWindows,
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

/// Index into `Derived::section_dirty` for the tabs that have a "Сбросить раздел" button.
pub(crate) fn section_index(tab: Tab) -> Option<usize> {
    match tab {
        Tab::SnowPhysics => Some(0),
        Tab::DriftsAndInput => Some(1),
        Tab::Rain => Some(2),
        Tab::Atmosphere => Some(3),
        Tab::Effects => Some(4),
        Tab::General | Tab::Performance => None,
    }
}

/// One row of the Performance tab's monitor list, precomputed from config and status.
#[derive(Debug, Default)]
pub(crate) struct MonitorRow {
    pub(crate) name: String,
    pub(crate) about: String,
    pub(crate) enabled: bool,
    pub(crate) fps_override: u32,
}

/// Values that depend only on config and status; recomputed once per state change, not per frame.
#[derive(Debug, Default)]
pub(crate) struct Derived {
    pub(crate) preset_modified: bool,
    /// Indexed by `section_index`.
    pub(crate) section_dirty: [bool; 5],
    pub(crate) monitors: Vec<MonitorRow>,
}

pub(crate) struct SettingsApp {
    pub(crate) tab: Tab,
    pub(crate) config: Config,
    pub(crate) status: RuntimeStatus,
    pub(crate) daemon_connected: bool,
    pub(crate) autostart: bool,
    pub(crate) autostart_error: Option<String>,
    pub(crate) local_update_status: UpdateStatus,
    pub(crate) local_update_info: Option<UpdateInfo>,
    pub(crate) status_banner: String,
    pub(crate) blacklist_input: String,
    pub(crate) whitelist_input: String,
    pub(crate) open_window_classes: Vec<String>,
    pub(crate) audio_devices: Vec<String>,
    pub(crate) audio_devices_loaded: bool,
    /// Live config differs from `saved` after an edit in this window.
    pub(crate) dirty_unsaved: bool,
    /// Last state known to be in config.toml.
    pub(crate) saved: Config,
    /// Modified time of config.toml when `saved` was last read or written by this window.
    pub(crate) disk_mtime: Option<SystemTime>,
    pub(crate) bar_dismissed: bool,
    /// A close was requested with unsaved edits; the bar asks whether to close anyway.
    pub(crate) close_armed: bool,
    /// "Save and close" was chosen; exit once the save has succeeded.
    pub(crate) close_after_save: bool,
    /// Openness of the floating save bar (true = shown).
    pub(crate) bar: Animation<bool>,
    /// Set by a successful save; the bar shows "Сохранено" until the next edit.
    pub(crate) saved_at: Option<Instant>,
    /// True for SAVED_FLASH after a save; drives a one-shot timer so the bar leaves on time.
    pub(crate) saved_flash: bool,
    pub(crate) switches: HashMap<SwitchId, Animation<bool>>,
    pub(crate) now: Instant,
    pub(crate) focus_rx: Arc<Mutex<mpsc::Receiver<()>>>,
    /// A `GetState` poll is outstanding; prevents stacking polls.
    pub(crate) poll_in_flight: bool,
    /// An `UpdateConfig` (live, not persisted) is outstanding.
    pub(crate) live_in_flight: bool,
    /// The config changed since the last live update was sent.
    pub(crate) live_pending: bool,
    /// A `FlushLive` timer is scheduled.
    pub(crate) live_flush_scheduled: bool,
    /// When the last live update was sent.
    pub(crate) live_last_sent: Option<Instant>,
    pub(crate) derived: Derived,
}

impl SettingsApp {
    pub(crate) fn boot(focus_rx: Arc<Mutex<mpsc::Receiver<()>>>) -> (Self, Task<Message>) {
        // Daemon state arrives through the first PollDaemon, never blocking startup.
        let mut config = Config::load_or_default().unwrap_or_default();
        sanitize(&mut config);

        let mut saved = Config::load_or_default().unwrap_or_default();
        sanitize(&mut saved);
        saved.validate();

        let mut app = Self {
            tab: Tab::General,
            config,
            status: RuntimeStatus::default(),
            daemon_connected: false,
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            autostart: de_platform::autostart::is_enabled(),
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            autostart: false,
            autostart_error: None,
            local_update_status: UpdateStatus::Idle,
            local_update_info: None,
            status_banner: String::new(),
            blacklist_input: String::new(),
            whitelist_input: String::new(),
            open_window_classes: Vec::new(),
            audio_devices: Vec::new(),
            audio_devices_loaded: false,
            dirty_unsaved: false,
            saved,
            disk_mtime: config_mtime(),
            bar_dismissed: false,
            close_armed: false,
            close_after_save: false,
            bar: Animation::new(false).easing(Easing::EaseOutCubic),
            saved_at: None,
            saved_flash: false,
            switches: HashMap::new(),
            now: Instant::now(),
            focus_rx,
            poll_in_flight: false,
            live_in_flight: false,
            live_pending: false,
            live_flush_scheduled: false,
            live_last_sent: None,
            derived: Derived::default(),
        };
        app.refresh_derived();

        (app, Task::done(Message::PollDaemon))
    }

    pub(crate) fn theme(&self) -> Theme {
        build_theme()
    }

    pub(crate) fn title(&self) -> String {
        self.t("DesktopEffects — Settings", "DesktopEffects — Настройки")
            .to_string()
    }

    /// Active UI language (English unless the user saved another one).
    pub(crate) fn lang(&self) -> Language {
        self.config.language
    }

    /// English/Russian string for the active UI language.
    pub(crate) fn t(&self, en: &'static str, ru: &'static str) -> &'static str {
        self.lang().t(en, ru)
    }

    pub(crate) fn subscription(&self) -> Subscription<Message> {
        let animating = self.bar.is_animating(self.now)
            || self.switches.values().any(|a| a.is_animating(self.now));
        Subscription::batch([
            iced::time::every(Duration::from_millis(450)).map(|_| Message::PollDaemon),
            window::open_events().map(Message::WindowOpened),
            window::close_requests().map(Message::CloseRequested),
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

    /// Applies an edit to the UI at once and queues it for the daemon (sent by `drive_live`).
    pub(crate) fn push_live_config(&mut self) {
        sanitize(&mut self.config);
        self.config.validate();
        self.live_pending = true;
        self.status_banner.clear();
        self.dirty_unsaved = self.config != self.saved;
        self.bar_dismissed = false;
        self.close_armed = false;
        self.close_after_save = false;
        self.saved_at = None;
        self.saved_flash = false;
    }

    /// Sends the queued config if no live update is in flight and the rate limit allows;
    /// otherwise schedules a `FlushLive` so the final value still goes out.
    fn drive_live(&mut self) -> Task<Message> {
        if !self.live_pending || self.live_in_flight {
            return Task::none();
        }
        if let Some(last) = self.live_last_sent {
            let elapsed = self.now.saturating_duration_since(last);
            if elapsed < LIVE_INTERVAL {
                if self.live_flush_scheduled {
                    return Task::none();
                }
                self.live_flush_scheduled = true;
                // The async block defers `sleep` until polled inside the runtime.
                let wait = LIVE_INTERVAL - elapsed;
                return Task::perform(async move { tokio::time::sleep(wait).await }, |_| {
                    Message::FlushLive
                });
            }
        }
        self.live_pending = false;
        self.live_in_flight = true;
        self.live_last_sent = Some(self.now);
        let request = IpcRequest::UpdateConfig {
            config: Box::new(self.config.clone()),
            persist: false,
        };
        Task::perform(ipc::request(request), |r| Message::IpcReply(IpcOp::Live, r))
    }

    /// Bookkeeping after a save attempt (daemon or offline): clears the bar and flashes "Сохранено".
    fn finish_save(&mut self) {
        self.dirty_unsaved = self.config != self.saved;
        if !self.dirty_unsaved && self.status_banner.is_empty() {
            self.saved_at = Some(self.now);
            self.saved_flash = true;
        }
    }

    /// Re-reads config.toml into `saved` when its modified time changed (external edit or tray reload).
    fn reload_if_changed_on_disk(&mut self) {
        let mtime = config_mtime();
        if mtime == self.disk_mtime {
            return;
        }
        self.disk_mtime = mtime;
        if let Ok(mut cfg) = Config::load_or_default() {
            sanitize(&mut cfg);
            cfg.validate();
            self.reconcile_disk_config(cfg);
        }
    }

    /// Adopts an external file change; a dirty draft stays, marked against the new saved state.
    pub(crate) fn reconcile_disk_config(&mut self, cfg: Config) {
        if !self.dirty_unsaved {
            self.config = cfg.clone();
        }
        self.saved = cfg;
        self.dirty_unsaved = self.config != self.saved;
    }

    fn on_ipc_reply(&mut self, op: IpcOp, reply: Result<IpcResponse, String>) -> Task<Message> {
        match op {
            IpcOp::Poll => {
                self.poll_in_flight = false;
                if let Ok(IpcResponse::State { config, status }) = reply {
                    self.daemon_connected = true;
                    self.status = *status;
                    if !self.dirty_unsaved {
                        let mut cfg = *config;
                        sanitize(&mut cfg);
                        self.config = cfg;
                    }
                } else {
                    self.daemon_connected = false;
                }
            }
            IpcOp::Live => {
                self.live_in_flight = false;
                self.daemon_connected = reply.is_ok();
                if let Ok(IpcResponse::Error(err)) = reply {
                    self.status_banner = format!(
                        "{} {err}",
                        self.t("Could not apply:", "Не удалось применить:")
                    );
                }
            }
            IpcOp::Save(snapshot) => {
                match reply {
                    Ok(IpcResponse::Ok) => {
                        self.daemon_connected = true;
                        self.saved = *snapshot;
                        self.disk_mtime = config_mtime();
                        // A live update may have raced the save; re-send so the daemon ends on the current value.
                        self.live_pending = true;
                    }
                    Ok(IpcResponse::Error(err)) => {
                        self.daemon_connected = true;
                        self.status_banner = format!(
                            "{} {err}",
                            self.t("Could not save:", "Не удалось сохранить:")
                        );
                    }
                    Ok(_) => {
                        self.daemon_connected = true;
                        self.status_banner = self
                            .t(
                                "Could not save: unexpected daemon response",
                                "Не удалось сохранить: неожиданный ответ демона",
                            )
                            .to_string();
                    }
                    Err(_) => {
                        // Daemon vanished mid-save: write the same snapshot directly.
                        self.daemon_connected = false;
                        match snapshot.save() {
                            Ok(_) => {
                                self.saved = *snapshot;
                                self.disk_mtime = config_mtime();
                            }
                            Err(err) => {
                                self.status_banner = format!(
                                    "{} {err}",
                                    self.t("Could not save:", "Не удалось сохранить:")
                                );
                            }
                        }
                    }
                }
                self.finish_save();
            }
            IpcOp::TogglePause => {
                if let Ok(IpcResponse::Ok) = reply {
                    self.status.paused = !self.status.paused;
                }
            }
            IpcOp::BlowAway | IpcOp::EffectAction => self.daemon_connected = reply.is_ok(),
            IpcOp::OpenWindows => {
                if let Ok(IpcResponse::OpenWindows(windows)) = reply {
                    let mut set = BTreeSet::new();
                    for w in windows {
                        if !w.is_desktop_or_panel && !w.app_class.trim().is_empty() {
                            set.insert(w.app_class);
                        }
                    }
                    self.open_window_classes = set.into_iter().collect();
                }
            }
        }
        Task::none()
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
        // Frame and flash ticks never change config or status, so the cache stays valid.
        let touches_state = !matches!(message, Message::Frame(_) | Message::SavedFlashElapsed);
        let task = self.handle(message);
        if touches_state {
            self.refresh_derived();
        }
        self.sync_bar();
        let live = self.drive_live();
        let mut tasks = vec![task, live];
        if self.close_after_save {
            if !self.status_banner.is_empty() {
                // Save failed: keep the window open so the error and the retry stay visible.
                self.close_after_save = false;
            } else if !self.dirty_unsaved {
                tasks.push(iced::exit());
                self.close_after_save = false;
            }
        }
        Task::batch(tasks)
    }

    pub(crate) fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectTab(tab) => {
                self.tab = tab;
                if tab == Tab::Effects && !self.audio_devices_loaded {
                    self.audio_devices = de_audio::output_device_names();
                    self.audio_devices_loaded = true;
                }
                if tab == Tab::Performance && self.open_window_classes.is_empty() {
                    return Task::done(Message::FetchOpenWindows);
                }
            }
            Message::LanguageSelected(language) => {
                if self.config.language != language {
                    self.config.language = language;
                    self.push_live_config();
                }
            }
            Message::PollDaemon => {
                let mut should_focus = false;
                if let Ok(rx) = self.focus_rx.lock() {
                    while rx.try_recv().is_ok() {
                        should_focus = true;
                    }
                }

                let mut tasks = Vec::new();
                if should_focus {
                    #[cfg(target_os = "macos")]
                    crate::macos::activate_settings_app();
                    tasks.push(iced::window::oldest().then(|maybe_id| {
                        if let Some(id) = maybe_id {
                            Task::batch([
                                iced::window::minimize(id, false),
                                iced::window::gain_focus(id),
                            ])
                        } else {
                            Task::none()
                        }
                    }));
                }
                self.reload_if_changed_on_disk();
                if !self.poll_in_flight {
                    self.poll_in_flight = true;
                    tasks.push(Task::perform(ipc::request(IpcRequest::GetState), |r| {
                        Message::IpcReply(IpcOp::Poll, r)
                    }));
                }
                return Task::batch(tasks);
            }
            Message::IpcReply(op, reply) => return self.on_ipc_reply(op, reply),
            Message::FlushLive => self.live_flush_scheduled = false,
            Message::ApplyPreset(preset) => {
                // Presets control snow/rain/atmosphere; festive effects keep their settings.
                let garland = self.config.garland.clone();
                let click_effects = self.config.click_effects.clone();
                let audio = self.config.audio.clone();
                self.config.active_preset = preset;
                self.config = self.preset_reference();
                self.config.garland = garland;
                self.config.click_effects = click_effects;
                self.config.audio = audio;
                self.push_live_config();
            }
            Message::ResetSection => {
                let reference = self.preset_reference();
                copy_section(self.tab, &reference, &mut self.config);
                self.push_live_config();
            }
            Message::DiscardChanges => match Config::load_or_default() {
                Ok(mut disk_cfg) => {
                    sanitize(&mut disk_cfg);
                    disk_cfg.validate();
                    self.saved = disk_cfg.clone();
                    self.config = disk_cfg;
                    self.push_live_config();
                }
                Err(e) => {
                    self.status_banner = format!(
                        "{} {e}",
                        self.t("Could not read config.toml:", "config.toml не читается:")
                    );
                    self.bar_dismissed = false;
                }
            },
            Message::DismissBar => self.bar_dismissed = true,
            Message::WindowOpened(id) => {
                #[cfg(target_os = "windows")]
                return window::run(id, apply_dark_frame).discard();
                #[cfg(target_os = "macos")]
                return window::run(id, crate::macos::apply_dark_titlebar).discard();
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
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
                // Physical S for QWERTY, logical "s" for layouts such as Dvorak.
                let is_s = matches!(physical_key, key::Physical::Code(key::Code::KeyS))
                    || matches!(&key, keyboard::Key::Character(c) if c.as_str().eq_ignore_ascii_case("s"));
                if modifiers.command() && is_s && self.dirty_unsaved {
                    return self.handle(Message::SaveConfig);
                }
                // Only events no widget captured arrive here: a focused text_input eats the first Esc
                // (unfocus), so the next Esc dismisses the bar.
                if key == keyboard::Key::Named(key::Named::Escape) {
                    if self.close_armed {
                        self.close_armed = false;
                        self.close_after_save = false;
                    } else if self.dirty_unsaved {
                        self.bar_dismissed = true;
                    }
                }
            }
            Message::Key(_) => {}
            Message::Switch { id, on, then } => {
                let now = self.now;
                self.switches
                    .entry(id)
                    .or_insert_with(|| {
                        Animation::new(!on)
                            .duration(SWITCH_DURATION)
                            .easing(Easing::EaseOutCubic)
                    })
                    .go_mut(on, now);
                return self.handle(*then);
            }
            Message::TogglePaused => {
                return Task::perform(ipc::request(IpcRequest::TogglePaused), |r| {
                    Message::IpcReply(IpcOp::TogglePause, r)
                });
            }
            Message::BlowAway => {
                return Task::perform(ipc::request(IpcRequest::BlowAway), |r| {
                    Message::IpcReply(IpcOp::BlowAway, r)
                });
            }
            Message::SaveConfig => {
                self.config.validate();
                self.status_banner.clear();
                let snapshot = self.config.clone();
                if self.daemon_connected {
                    let request = IpcRequest::UpdateConfig {
                        config: Box::new(snapshot.clone()),
                        persist: true,
                    };
                    return Task::perform(ipc::request(request), move |r| {
                        Message::IpcReply(IpcOp::Save(Box::new(snapshot)), r)
                    });
                }
                // Daemon not running: write config.toml directly.
                match self.config.save() {
                    Ok(_) => {
                        self.saved = snapshot;
                        self.disk_mtime = config_mtime();
                    }
                    Err(err) => {
                        self.status_banner = format!(
                            "{} {err}",
                            self.t("Could not save:", "Не удалось сохранить:")
                        );
                    }
                }
                self.finish_save();
            }
            Message::CloseRequested(_) => {
                // Clean config, or the second close while the question is shown: close now.
                if !self.dirty_unsaved || self.close_armed {
                    return iced::exit();
                }
                self.close_armed = true;
                self.bar_dismissed = false;
                self.status_banner.clear();
            }
            Message::CloseWithoutSaving => return iced::exit(),
            Message::CancelClose => {
                self.close_armed = false;
                self.close_after_save = false;
            }
            Message::SaveAndClose => {
                self.close_after_save = true;
                return self.handle(Message::SaveConfig);
            }
            Message::SavedFlashElapsed => self.saved_flash = false,
            Message::SceneSelected(mode) => {
                self.config.scene.primary = mode;
                self.config.scene.secondary = mode.other();
                self.config.scene.mix_enabled = false;
                self.push_live_config();
            }
            Message::MixToggled(mix) => {
                self.config.scene.mix_enabled = mix;
                self.config.scene.secondary = self.config.scene.primary.other();
                self.push_live_config();
            }
            Message::SnowStyleChanged(style) => {
                self.config.snow.snow_style = style;
                self.push_live_config();
            }
            Message::SnowShapeChanged(shape) => {
                self.config.snow.snow_shape = shape;
                self.push_live_config();
            }
            Message::LiveWeatherToggled(v) => {
                self.config.snow.live_weather = v;
                self.push_live_config();
            }
            Message::IntensityChanged(v) => {
                self.config.snow.intensity = v;
                self.push_live_config();
            }
            Message::FlakeSizeChanged(v) => {
                self.config.snow.flake_size_px = v;
                self.push_live_config();
            }
            Message::StyleMixChanged(v) => {
                self.config.snow.style_mix = v;
                self.push_live_config();
            }
            Message::OpacityChanged(v) => {
                self.config.snow.opacity = v;
                self.push_live_config();
            }
            Message::WindStrengthChanged(v) => {
                self.config.snow.wind_strength = v;
                self.push_live_config();
            }
            Message::WindDirectionChanged(v) => {
                self.config.snow.wind_direction_deg = v;
                self.push_live_config();
            }
            Message::GustinessChanged(v) => {
                self.config.snow.gustiness = v;
                self.push_live_config();
            }
            Message::AccumulationChanged(v) => {
                self.config.snow.accumulation_rate = v;
                self.push_live_config();
            }
            Message::MaxDriftChanged(v) => {
                self.config.snow.max_drift_height_px = v;
                self.push_live_config();
            }
            Message::AvalancheChanged(v) => {
                self.config.snow.avalanche_rate = v;
                self.push_live_config();
            }
            Message::MeltRateChanged(v) => {
                self.config.snow.melt_rate = v;
                self.push_live_config();
            }
            Message::CursorRadiusChanged(v) => {
                self.config.snow.cursor_radius_px = v;
                self.push_live_config();
            }
            Message::CursorForceChanged(v) => {
                self.config.snow.cursor_force = v;
                self.push_live_config();
            }
            Message::ShakeSensitivityChanged(v) => {
                self.config.snow.window_shake_sensitivity = v;
                self.push_live_config();
            }
            Message::RoundedCornersToggled(v) => {
                self.config.snow.rounded_corners = v;
                self.push_live_config();
            }
            Message::CornerRadiusChanged(v) => {
                self.config.snow.corner_radius_px = v;
                self.push_live_config();
            }
            Message::DriftSparklesToggled(v) => {
                self.config.snow.drift_sparkles = v;
                self.push_live_config();
            }
            Message::WallpaperShadowTintToggled(v) => {
                self.config.snow.wallpaper_shadow_tint = v;
                self.push_live_config();
            }
            Message::SnowballsToggled(v) => {
                self.config.snow.snowballs_enabled = v;
                self.push_live_config();
            }
            Message::RainIntensityChanged(v) => {
                self.config.rain.intensity = v;
                self.push_live_config();
            }
            Message::RainDropSizeChanged(v) => {
                self.config.rain.drop_size = v;
                self.push_live_config();
            }
            Message::RainOpacityChanged(v) => {
                self.config.rain.opacity = v;
                self.push_live_config();
            }
            Message::RainWindStrengthChanged(v) => {
                self.config.rain.wind_strength = v;
                self.push_live_config();
            }
            Message::RainWindDirectionChanged(v) => {
                self.config.rain.wind_direction_deg = v;
                self.push_live_config();
            }
            Message::RainGustinessChanged(v) => {
                self.config.rain.gustiness = v;
                self.push_live_config();
            }
            Message::RainDropSurfaceChanged(surface) => {
                self.config.rain.drop_surface = surface;
                self.push_live_config();
            }
            Message::RainGlassDensityChanged(v) => {
                self.config.rain.glass_density = v;
                self.push_live_config();
            }
            Message::RainGlassDropsToggled(v) => {
                self.config.rain.glass_drops_enabled = v;
                self.push_live_config();
            }
            Message::RainSplashesToggled(v) => {
                self.config.rain.splashes_enabled = v;
                self.push_live_config();
            }
            Message::RainCursorWiperToggled(v) => {
                self.config.rain.cursor_wiper_enabled = v;
                self.push_live_config();
            }
            Message::RainMistChanged(v) => {
                self.config.rain.mist_intensity = v;
                self.push_live_config();
            }
            Message::CondensationToggled(v) => {
                self.config.condensation.enabled = v;
                self.push_live_config();
            }
            Message::CondensationZoneChanged(zone) => {
                self.config.condensation.zone = zone;
                self.push_live_config();
            }
            Message::CondensationDensityChanged(v) => {
                self.config.condensation.density = v;
                self.push_live_config();
            }
            Message::CondensationBuildupChanged(v) => {
                self.config.condensation.buildup_rate = v;
                self.push_live_config();
            }
            Message::CondensationRefogChanged(v) => {
                self.config.condensation.refog_rate = v;
                self.push_live_config();
            }
            Message::CondensationWipeRadiusChanged(v) => {
                self.config.condensation.wipe_radius_px = v;
                self.push_live_config();
            }
            Message::CondensationDripsToggled(v) => {
                self.config.condensation.drips_enabled = v;
                self.push_live_config();
            }
            Message::ClearCondensation => {
                return Task::perform(ipc::request(IpcRequest::ClearCondensation), |r| {
                    Message::IpcReply(IpcOp::EffectAction, r)
                });
            }
            Message::LiquidGlassModeChanged(mode) => {
                self.config.liquid_glass.backdrop_mode = mode;
                self.push_live_config();
            }
            Message::LiquidGlassRefractionChanged(v) => {
                self.config.liquid_glass.refraction_strength = v;
                self.push_live_config();
            }
            Message::LiquidGlassBlurChanged(v) => {
                self.config.liquid_glass.blur_strength = v;
                self.push_live_config();
            }
            Message::LiquidGlassDispersionChanged(v) => {
                self.config.liquid_glass.dispersion = v;
                self.push_live_config();
            }
            Message::LiquidGlassCausticsChanged(v) => {
                self.config.liquid_glass.caustic_intensity = v;
                self.push_live_config();
            }
            Message::LiquidGlassCaptureFpsChanged(fps) => {
                self.config.liquid_glass.live_capture_fps = fps;
                self.push_live_config();
            }
            Message::IciclesToggled(v) => {
                self.config.atmosphere.icicles_enabled = v;
                if v {
                    self.config.quality.icicles_enabled = true;
                    if self.config.quality.icicles_detail_level == 0 {
                        self.config.quality.icicles_detail_level = 1;
                    }
                }
                self.push_live_config();
            }
            Message::WindowIciclesToggled(v) => {
                self.config.atmosphere.window_icicles_enabled = v;
                if v {
                    self.config.quality.icicles_enabled = true;
                    if self.config.quality.icicles_detail_level == 0 {
                        self.config.quality.icicles_detail_level = 1;
                    }
                }
                self.push_live_config();
            }
            Message::IcicleDropsToggled(v) => {
                self.config.atmosphere.icicle_drops_enabled = v;
                if v {
                    self.config.quality.icicles_enabled = true;
                    if self.config.quality.icicles_detail_level == 0 {
                        self.config.quality.icicles_detail_level = 1;
                    }
                }
                self.push_live_config();
            }
            Message::IcicleLengthChanged(v) => {
                self.config.atmosphere.icicle_max_length_px = v;
                self.push_live_config();
            }
            Message::DropAllIcicles => {
                return Task::perform(ipc::request(IpcRequest::DropAllIcicles), |r| {
                    Message::IpcReply(IpcOp::EffectAction, r)
                });
            }
            Message::RegrowAllIcicles => {
                return Task::perform(ipc::request(IpcRequest::RegrowAllIcicles), |r| {
                    Message::IpcReply(IpcOp::EffectAction, r)
                });
            }
            Message::FrostToggled(v) => {
                self.config.atmosphere.frost_enabled = v;
                self.config.quality.frost_enabled = v;
                if v && self.config.quality.frost_detail_level == 0 {
                    self.config.quality.frost_detail_level = 1;
                }
                self.push_live_config();
            }
            Message::DesktopIceToggled(v) => {
                self.config.atmosphere.desktop_ice_enabled = v;
                self.push_live_config();
            }
            Message::DesktopIceStyleChanged(style) => {
                self.config.atmosphere.desktop_ice_style = style;
                self.push_live_config();
            }
            Message::DesktopIceIntensityChanged(v) => {
                self.config.atmosphere.desktop_ice_intensity = v;
                self.push_live_config();
            }
            Message::DesktopIceRefreezeChanged(v) => {
                self.config.atmosphere.desktop_ice_refreeze_rate = v;
                self.push_live_config();
            }
            Message::DesktopIceOnlyWinterToggled(v) => {
                self.config.atmosphere.desktop_ice_only_winter = v;
                self.push_live_config();
            }
            Message::ResetDesktopIce => {
                return Task::perform(ipc::request(IpcRequest::ResetDesktopIce), |r| {
                    Message::IpcReply(IpcOp::EffectAction, r)
                });
            }
            Message::DeepFrostToggled(v) => {
                self.config.atmosphere.deep_corner_frost = v;
                self.push_live_config();
            }
            Message::FrostMeltToggled(v) => {
                self.config.atmosphere.corner_frost_cursor_melt = v;
                self.push_live_config();
            }
            Message::FrostDensityChanged(v) => {
                self.config.atmosphere.frost_density = v;
                self.push_live_config();
            }
            Message::FogIntensityChanged(v) => {
                self.config.atmosphere.fog_blizzard_intensity = v;
                if v > 0.01 && self.config.quality.fog_blizzard_level == 0 {
                    self.config.quality.fog_blizzard_level = 1;
                }
                self.push_live_config();
            }
            Message::TimeOfDayToggled(v) => {
                self.config.atmosphere.time_of_day_tint = v;
                self.config.quality.time_of_day_tint_enabled = v;
                self.push_live_config();
            }
            Message::GarlandToggled(v) => {
                self.config.garland.enabled = v;
                self.push_live_config();
            }
            Message::GarlandPaletteChanged(palette) => {
                self.config.garland.palette = palette;
                self.push_live_config();
            }
            Message::GarlandModeChanged(mode) => {
                self.config.garland.mode = mode;
                self.push_live_config();
            }
            Message::GarlandSnowToggled(v) => {
                self.config.garland.snow_on_wire = v;
                self.push_live_config();
            }
            Message::GarlandOpacityChanged(v) => {
                self.config.garland.opacity = v;
                self.push_live_config();
            }
            Message::ClickEffectsToggled(v) => {
                self.config.click_effects.enabled = v;
                self.push_live_config();
            }
            Message::ClickStyleChanged(style) => {
                self.config.click_effects.style = style;
                self.push_live_config();
            }
            Message::ClickScaleChanged(v) => {
                self.config.click_effects.scale = v;
                self.push_live_config();
            }
            Message::AudioToggled(v) => {
                self.config.audio.enabled = v;
                self.push_live_config();
            }
            Message::AudioVolumeChanged(v) => {
                self.config.audio.volume = v;
                self.push_live_config();
            }
            Message::AudioDeviceSelected(device) => {
                self.config.audio.device = device.filter(|name| !name.trim().is_empty());
                self.push_live_config();
            }
            Message::OpenReleasePage(url) => de_platform::open_url(&url),
            Message::QuitDaemon => {
                if self.daemon_connected {
                    return Task::perform(ipc::request(IpcRequest::Shutdown), |_| {
                        Message::CloseWithoutSaving
                    });
                }
                return iced::exit();
            }
            Message::AutoUpdateToggled(enabled) => {
                self.config.updates.auto_update = enabled;
                self.push_live_config();
            }
            Message::CheckForUpdates => {
                if self.daemon_connected {
                    self.status.update_status = UpdateStatus::Checking;
                    return Task::perform(ipc::request(IpcRequest::CheckForUpdates), |r| {
                        Message::IpcReply(IpcOp::EffectAction, r)
                    });
                }
                self.local_update_status = UpdateStatus::Checking;
                #[cfg(not(test))]
                return Task::perform(
                    async {
                        tokio::task::spawn_blocking(|| {
                            de_core::update::check_latest_release().map_err(|err| err.to_string())
                        })
                        .await
                        .unwrap_or_else(|err| Err(err.to_string()))
                    },
                    Message::LocalUpdateCheckDone,
                );
            }
            Message::InstallUpdate => {
                if self.daemon_connected {
                    let version = match &self.status.update_status {
                        UpdateStatus::Available { version, .. } => version.clone(),
                        _ => self
                            .status
                            .latest_version
                            .clone()
                            .unwrap_or_else(|| "latest".to_string()),
                    };
                    self.status.update_status = UpdateStatus::Downloading { version };
                    return Task::perform(ipc::request(IpcRequest::InstallUpdate), |r| {
                        Message::IpcReply(IpcOp::EffectAction, r)
                    });
                }
                if let Some(info) = self.local_update_info.clone() {
                    let version = info.latest_version.clone();
                    self.local_update_status = UpdateStatus::Downloading {
                        version: version.clone(),
                    };
                    #[cfg(not(test))]
                    return Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                de_core::update::download_and_install_update(&info, |_| {})
                                    .map(|_| version)
                                    .map_err(|err| err.to_string())
                            })
                            .await
                            .unwrap_or_else(|err| Err(err.to_string()))
                        },
                        Message::LocalUpdateInstallDone,
                    );
                }
            }
            Message::LocalUpdateCheckDone(result) => match result {
                Ok(info) => {
                    self.local_update_status = if info.update_available {
                        UpdateStatus::Available {
                            version: info.latest_version.clone(),
                            url: info.url.clone(),
                            can_auto_install: info.can_auto_install(),
                        }
                    } else {
                        UpdateStatus::UpToDate
                    };
                    self.local_update_info = Some(info);
                }
                Err(err) => {
                    self.local_update_status = UpdateStatus::Failed(err);
                }
            },
            Message::LocalUpdateInstallDone(result) => match result {
                Ok(version) => {
                    self.local_update_status = UpdateStatus::InstalledNeedsRestart { version };
                }
                Err(err) => {
                    self.local_update_status = UpdateStatus::Failed(err);
                }
            },
            Message::PaceModeSelected(mode) => {
                self.config.performance.pace_mode = mode;
                self.push_live_config();
            }
            Message::ShowInScreenshotsToggled(v) => {
                self.config.performance.show_in_screenshots = v;
                self.push_live_config();
            }
            Message::PauseOnScreenLockToggled(v) => {
                self.config.performance.pause_on_screen_lock = v;
                self.push_live_config();
            }
            Message::AutostartToggled(v) => {
                #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
                match de_platform::autostart::set_enabled(v) {
                    Ok(()) => {
                        self.autostart = v;
                        self.autostart_error = None;
                    }
                    Err(err) => {
                        self.autostart_error = Some(format!(
                            "{} {err}",
                            self.t(
                                "Could not change autostart:",
                                "Не удалось изменить автозапуск:"
                            )
                        ));
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
                let _ = v;
            }
            Message::FpsCapChanged(v) => {
                self.config.performance.fps_cap = v;
                self.push_live_config();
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
                self.push_live_config();
            }
            Message::FullscreenReduceFpsChanged(fps) => {
                self.config.performance.fullscreen_action = FullscreenAction::ReduceFps(fps.max(1));
                self.push_live_config();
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
                    self.push_live_config();
                }
            }
            Message::RemoveBlacklistEntry(idx) => {
                if idx < self.config.performance.fullscreen_blacklist.len() {
                    self.config.performance.fullscreen_blacklist.remove(idx);
                    self.push_live_config();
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
                    self.push_live_config();
                }
            }
            Message::RemoveWhitelistEntry(idx) => {
                if idx < self.config.performance.fullscreen_whitelist.len() {
                    self.config.performance.fullscreen_whitelist.remove(idx);
                    self.push_live_config();
                }
            }
            Message::FetchOpenWindows => {
                return Task::perform(ipc::request(IpcRequest::GetOpenWindows), |r| {
                    Message::IpcReply(IpcOp::OpenWindows, r)
                });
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
                    self.push_live_config();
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
                    self.push_live_config();
                }
            }
            Message::BatterySaverToggled(v) => {
                self.config.performance.battery_saver_enabled = v;
                self.push_live_config();
            }
            Message::BatteryPresetSelected(preset) => {
                self.config.performance.battery_preset = preset;
                self.push_live_config();
            }
            Message::BatteryNotifyToggled(v) => {
                self.config.performance.battery_notify = v;
                self.push_live_config();
            }
            Message::MonitorToggled(name, enabled) => {
                let entry = self.config.monitors.entry(name).or_default();
                entry.enabled = enabled;
                self.push_live_config();
            }
            Message::MonitorFpsCapChanged(name, cap) => {
                let entry = self.config.monitors.entry(name).or_default();
                entry.fps_cap_override = if cap == 0 { None } else { Some(cap) };
                self.push_live_config();
            }
        }
        Task::none()
    }

    /// Label + hint on the left, animated switch on the right. `id` keys the animation.
    pub(crate) fn toggle_row<'a>(
        &self,
        id: SwitchId,
        label: impl Into<String>,
        hint: impl Into<String>,
        value: bool,
        on_toggle: impl Fn(bool) -> Message + 'a,
        enabled: bool,
    ) -> Element<'a, Message> {
        let label = label.into();
        let pos = match self.switches.get(&id) {
            Some(anim) if anim.value() == value => anim.interpolate(0.0, 1.0, self.now),
            _ => f32::from(u8::from(value)),
        };
        let msg = enabled.then(|| Message::Switch {
            id,
            on: !value,
            then: Box::new(on_toggle(!value)),
        });
        control_row(label, hint, switch(pos, enabled, msg), enabled)
    }

    /// Effective update status from the live daemon, or from local offline checks.
    pub(crate) fn effective_update_status(&self) -> UpdateStatus {
        if self.daemon_connected {
            if !matches!(self.status.update_status, UpdateStatus::Idle) {
                return self.status.update_status.clone();
            }
            if self.status.update_available
                && let Some(version) = &self.status.latest_version
            {
                return UpdateStatus::Available {
                    version: version.clone(),
                    url: self.status.update_url.clone().unwrap_or_else(|| {
                        "https://github.com/MKUltra6969/desktopeffects/releases/latest".to_string()
                    }),
                    can_auto_install: de_core::update::can_self_update().is_ok(),
                };
            }
            UpdateStatus::Idle
        } else {
            self.local_update_status.clone()
        }
    }

    /// True when a newer release is available and awaits installation or user action.
    pub(crate) fn has_available_update(&self) -> bool {
        matches!(
            self.effective_update_status(),
            UpdateStatus::Available { .. } | UpdateStatus::InstalledNeedsRestart { .. }
        )
    }

    /// Short localized Liquid Glass status for the Overview status card.
    pub(crate) fn liquid_glass_status_short(&self) -> String {
        match &self.status.backdrop_status {
            BackdropStatus::ProceduralOnly => self.t("Simple", "Упрощённый").to_string(),
            BackdropStatus::WallpaperActive => self.t("Wallpaper", "Обои").to_string(),
            BackdropStatus::LiveCaptureActive => self.t("Live screen", "Живой экран").to_string(),
            BackdropStatus::FallbackToWallpaper(_) => {
                self.t("Wallpaper (fallback)", "Обои (резерв)").to_string()
            }
            BackdropStatus::FallbackToProcedural(_) => {
                self.t("Simple (fallback)", "Упрощённый (резерв)").to_string()
            }
        }
    }

    /// Calm localized status hint for the Liquid Glass card on the Rain tab.
    pub(crate) fn liquid_glass_status_hint(&self) -> String {
        let mode = self.config.liquid_glass.backdrop_mode;
        if !self.daemon_connected {
            if mode == LiquidGlassMode::LiveScreen && self.config.performance.show_in_screenshots {
                return self
                    .t(
                        "Live screen capture is unavailable while \"Show in screenshots\" is enabled; wallpaper fallback will be used.",
                        "Захват живого экрана недоступен, пока включён показ на скриншотах — вместо него будут использоваться обои.",
                    )
                    .to_string();
            }
            return match mode {
                LiquidGlassMode::Procedural => self.t(
                    "Fast built-in glass simulation — works everywhere with minimal load.",
                    "Лёгкий встроенный эффект стекла — работает везде с минимальной нагрузкой.",
                ),
                LiquidGlassMode::Wallpaper => self.t(
                    "Refracts and blurs your desktop wallpaper while effects are running.",
                    "Преломляет и размывает обои рабочего стола, когда эффекты запущены.",
                ),
                LiquidGlassMode::LiveScreen => self.t(
                    "Refracts open windows behind droplets when supported; falls back to wallpaper otherwise.",
                    "Преломляет открытые окна за каплями, если это поддерживается системой; иначе использует обои.",
                ),
            }
            .to_string();
        }

        match &self.status.backdrop_status {
            BackdropStatus::ProceduralOnly => self
                .t(
                    "Active: Simple glass effect (no screen capture).",
                    "Сейчас активно: упрощённый эффект стекла (без захвата экрана).",
                )
                .to_string(),
            BackdropStatus::WallpaperActive => self
                .t(
                    "Active: Wallpaper mode (real refraction and frosted blur from your wallpaper).",
                    "Сейчас активно: режим обоев (реальное преломление и размытие ваших обоев).",
                )
                .to_string(),
            BackdropStatus::LiveCaptureActive => self
                .t(
                    "Active: Live screen capture (real refraction over open windows).",
                    "Сейчас активно: живой экран (реальное преломление поверх открытых окон).",
                )
                .to_string(),
            BackdropStatus::FallbackToWallpaper(reason) => {
                let detail = self.format_backdrop_fallback_reason(reason);
                format!(
                    "{}: {detail}",
                    self.t("Fallback to wallpaper", "Используются обои (резерв)")
                )
            }
            BackdropStatus::FallbackToProcedural(reason) => {
                let detail = self.format_backdrop_fallback_reason(reason);
                format!(
                    "{}: {detail}",
                    self.t("Fallback to simple mode", "Упрощённый режим (резерв)")
                )
            }
        }
    }

    fn format_backdrop_fallback_reason(&self, reason: &str) -> String {
        let trimmed = reason.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("excluded") || lower.contains("screenshot") {
            self.t(
                "turn off \"Show in screenshots\" on the Performance tab to use Live screen.",
                "выключите «Показывать на скриншотах» на вкладке «Производительность», чтобы работал живой экран.",
            )
            .to_string()
        } else if lower.contains("next milestone") {
            self.t(
                "live screen capture on macOS (ScreenCaptureKit) will be enabled in a future update.",
                "захват живого экрана на macOS (ScreenCaptureKit) появится в ближайшем обновлении.",
            )
            .to_string()
        } else if lower.contains("screen recording") || lower.contains("permission") {
            self.t(
                "grant Screen Recording permission in System Settings to use Live screen.",
                "выдайте разрешение «Запись экрана» в Системных настройках, чтобы работал живой экран.",
            )
            .to_string()
        } else if lower.contains("screencapturekit") {
            format!(
                "{} ({trimmed}).",
                self.t(
                    "live screen capture via ScreenCaptureKit is unavailable",
                    "захват живого экрана через ScreenCaptureKit недоступен",
                )
            )
        } else if lower.contains("wayland") || lower.contains("pipewire") || lower.contains("portal") {
            format!(
                "{} ({trimmed}).",
                self.t(
                    "live screen capture is unavailable on Wayland",
                    "захват живого экрана недоступен в Wayland",
                )
            )
        } else if trimmed.is_empty() {
            self.t(
                "selected mode is not supported on this desktop.",
                "выбранный режим сейчас недоступен в этом окружении.",
            )
            .to_string()
        } else {
            format!("{trimmed}.")
        }
    }

    /// Config as the active preset would set it, with default effect parameters.
    pub(crate) fn preset_reference(&self) -> Config {
        let mut reference = self.config.clone();
        reference.snow = Default::default();
        reference.rain = Default::default();
        reference.condensation = Default::default();
        reference.liquid_glass = Default::default();
        reference.atmosphere = Default::default();
        reference.garland = Default::default();
        reference.click_effects = Default::default();
        reference.audio = Default::default();
        reference.apply_preset(if self.config.active_preset == PresetKind::Custom {
            PresetKind::Mid
        } else {
            self.config.active_preset
        });
        reference
    }

    fn section_differs_from(&self, tab: Tab, reference: &Config) -> bool {
        let mut reset = self.config.clone();
        copy_section(tab, reference, &mut reset);
        reset != self.config
    }

    fn preset_modified_from(&self, reference: &Config) -> bool {
        reference.snow != self.config.snow
            || reference.rain != self.config.rain
            || reference.condensation != self.config.condensation
            || reference.liquid_glass != self.config.liquid_glass
            || reference.atmosphere != self.config.atmosphere
            || reference.quality != self.config.quality
    }

    /// Recomputes `derived` from config and status; the one place that builds the cache.
    pub(crate) fn refresh_derived(&mut self) {
        let reference = self.preset_reference();
        let preset_modified = self.preset_modified_from(&reference);
        let mut section_dirty = [false; 5];
        for tab in [
            Tab::SnowPhysics,
            Tab::DriftsAndInput,
            Tab::Rain,
            Tab::Atmosphere,
            Tab::Effects,
        ] {
            if let Some(i) = section_index(tab) {
                section_dirty[i] = self.section_differs_from(tab, &reference);
            }
        }

        let info: HashMap<&str, &MonitorInfo> = self
            .status
            .active_monitors
            .iter()
            .map(|m| (m.name.as_str(), m))
            .collect();
        let mut names: BTreeSet<String> = self.config.monitors.keys().cloned().collect();
        names.extend(self.status.active_monitors.iter().map(|m| m.name.clone()));
        let monitors = names
            .into_iter()
            .map(|name| {
                let enabled = self.config.is_monitor_enabled(&name);
                let fps_override = self
                    .config
                    .monitors
                    .get(&name)
                    .and_then(|o| o.fps_cap_override)
                    .unwrap_or(0);
                let mut about = info
                    .get(name.as_str())
                    .map(|m| {
                        format!(
                            "{}×{}, {:.0} {}",
                            m.width,
                            m.height,
                            m.refresh_hz,
                            self.t("Hz", "Гц")
                        )
                    })
                    .unwrap_or_else(|| self.t("Not connected", "Не подключён").to_string());
                if let Some((_, fps)) = self.status.per_monitor_fps.iter().find(|(n, _)| *n == name)
                {
                    about = format!("{about} · {} {fps:.0} FPS", self.t("now", "сейчас"));
                }
                MonitorRow {
                    name,
                    about,
                    enabled,
                    fps_override,
                }
            })
            .collect();

        self.derived = Derived {
            preset_modified,
            section_dirty,
            monitors,
        };
    }

    #[cfg(test)]
    pub(crate) fn section_differs(&self, tab: Tab) -> bool {
        self.section_differs_from(tab, &self.preset_reference())
    }

    #[cfg(test)]
    pub(crate) fn preset_modified(&self) -> bool {
        self.preset_modified_from(&self.preset_reference())
    }
}

/// Copies one tab's parameters from `from` into `to` (used by "Сбросить раздел").
pub(crate) fn copy_section(tab: Tab, from: &Config, to: &mut Config) {
    let (f, t) = (&from.snow, &mut to.snow);
    match tab {
        Tab::SnowPhysics => {
            t.snow_style = f.snow_style;
            t.snow_shape = f.snow_shape;
            t.live_weather = f.live_weather;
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
            t.snowballs_enabled = f.snowballs_enabled;
            t.rounded_corners = f.rounded_corners;
            t.corner_radius_px = f.corner_radius_px;
            t.drift_sparkles = f.drift_sparkles;
            t.wallpaper_shadow_tint = f.wallpaper_shadow_tint;
        }
        Tab::Rain => {
            to.rain = from.rain.clone();
            to.condensation = from.condensation.clone();
            to.liquid_glass = from.liquid_glass.clone();
        }
        Tab::Atmosphere => {
            to.atmosphere = from.atmosphere.clone();
            // Only the atmosphere toggles/levels; particle budget, grid, layers and fps stay as they are.
            let (fq, tq) = (&from.quality, &mut to.quality);
            tq.icicles_enabled = fq.icicles_enabled;
            tq.icicles_detail_level = fq.icicles_detail_level;
            tq.frost_enabled = fq.frost_enabled;
            tq.frost_detail_level = fq.frost_detail_level;
            tq.fog_blizzard_level = fq.fog_blizzard_level;
            tq.time_of_day_tint_enabled = fq.time_of_day_tint_enabled;
        }
        Tab::Effects => {
            to.garland = from.garland.clone();
            to.click_effects = from.click_effects.clone();
            to.audio = from.audio.clone();
        }
        Tab::General | Tab::Performance => {}
    }
}

/// Modified time of config.toml (None when missing or unknown). Metadata only, no reads.
#[cfg(not(test))]
fn config_mtime() -> Option<SystemTime> {
    let path = Config::default_config_path().ok()?;
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Tests never touch the real config file.
#[cfg(test)]
fn config_mtime() -> Option<SystemTime> {
    None
}

/// Replaces non-finite f32 values (NaN, inf) in the effect configs with their defaults.
pub(crate) fn sanitize(config: &mut Config) {
    fn fix(v: &mut f32, default: f32) {
        if !v.is_finite() {
            *v = default;
        }
    }
    let (s, r, a) = (
        SnowConfig::default(),
        RainConfig::default(),
        AtmosphereConfig::default(),
    );
    let (cd, lg) = (CondensationConfig::default(), LiquidGlassConfig::default());
    let (g, e, au) = (
        GarlandConfig::default(),
        ClickEffectsConfig::default(),
        AudioConfig::default(),
    );
    let c = &mut config.snow;
    fix(&mut c.intensity, s.intensity);
    fix(&mut c.flake_size_px, s.flake_size_px);
    fix(&mut c.style_mix, s.style_mix);
    fix(&mut c.opacity, s.opacity);
    fix(&mut c.wind_strength, s.wind_strength);
    fix(&mut c.wind_direction_deg, s.wind_direction_deg);
    fix(&mut c.gustiness, s.gustiness);
    fix(&mut c.accumulation_rate, s.accumulation_rate);
    fix(&mut c.max_drift_height_px, s.max_drift_height_px);
    fix(&mut c.avalanche_rate, s.avalanche_rate);
    fix(&mut c.melt_rate, s.melt_rate);
    fix(&mut c.cursor_radius_px, s.cursor_radius_px);
    fix(&mut c.cursor_force, s.cursor_force);
    fix(&mut c.window_shake_sensitivity, s.window_shake_sensitivity);
    fix(&mut c.corner_radius_px, s.corner_radius_px);
    let c = &mut config.rain;
    fix(&mut c.intensity, r.intensity);
    fix(&mut c.drop_size, r.drop_size);
    fix(&mut c.opacity, r.opacity);
    fix(&mut c.wind_strength, r.wind_strength);
    fix(&mut c.wind_direction_deg, r.wind_direction_deg);
    fix(&mut c.gustiness, r.gustiness);
    fix(&mut c.glass_density, r.glass_density);
    fix(&mut c.mist_intensity, r.mist_intensity);
    let c = &mut config.condensation;
    fix(&mut c.density, cd.density);
    fix(&mut c.buildup_rate, cd.buildup_rate);
    fix(&mut c.refog_rate, cd.refog_rate);
    fix(&mut c.wipe_radius_px, cd.wipe_radius_px);
    let c = &mut config.liquid_glass;
    fix(&mut c.refraction_strength, lg.refraction_strength);
    fix(&mut c.blur_strength, lg.blur_strength);
    fix(&mut c.dispersion, lg.dispersion);
    fix(&mut c.caustic_intensity, lg.caustic_intensity);
    let c = &mut config.atmosphere;
    fix(&mut c.icicle_max_length_px, a.icicle_max_length_px);
    fix(&mut c.desktop_ice_intensity, a.desktop_ice_intensity);
    fix(&mut c.desktop_ice_refreeze_rate, a.desktop_ice_refreeze_rate);
    fix(&mut c.frost_density, a.frost_density);
    fix(&mut c.fog_blizzard_intensity, a.fog_blizzard_intensity);
    fix(&mut config.garland.opacity, g.opacity);
    fix(&mut config.click_effects.scale, e.scale);
    fix(&mut config.audio.volume, au.volume);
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

#[cfg(test)]
mod macos_fallback_tests {
    use super::*;

    fn test_app(language: Language) -> SettingsApp {
        let (_tx, rx) = mpsc::channel();
        let config = Config {
            language,
            ..Config::default()
        };
        SettingsApp {
            tab: Tab::Rain,
            config: config.clone(),
            status: RuntimeStatus::default(),
            daemon_connected: true,
            autostart: false,
            autostart_error: None,
            local_update_status: UpdateStatus::Idle,
            local_update_info: None,
            status_banner: String::new(),
            blacklist_input: String::new(),
            whitelist_input: String::new(),
            open_window_classes: vec![],
            audio_devices: vec![],
            audio_devices_loaded: true,
            dirty_unsaved: false,
            saved: config,
            disk_mtime: None,
            bar_dismissed: false,
            close_armed: false,
            close_after_save: false,
            bar: Animation::new(false),
            saved_at: None,
            saved_flash: false,
            switches: HashMap::new(),
            now: Instant::now(),
            focus_rx: Arc::new(Mutex::new(rx)),
            poll_in_flight: false,
            live_in_flight: false,
            live_pending: false,
            live_flush_scheduled: false,
            live_last_sent: None,
            derived: Derived::default(),
        }
    }

    #[test]
    fn macos_backdrop_fallback_reasons_are_localized_in_en_and_ru() {
        let mut en = test_app(Language::Eng);
        let mut ru = test_app(Language::Rus);

        en.status.backdrop_status = BackdropStatus::FallbackToWallpaper(
            "Live screen capture on macOS will be enabled in the next milestone (ScreenCaptureKit)"
                .into(),
        );
        ru.status.backdrop_status = en.status.backdrop_status.clone();
        assert!(en.liquid_glass_status_hint().contains("future update"));
        assert!(ru.liquid_glass_status_hint().contains("ближайшем обновлении"));

        en.status.backdrop_status = BackdropStatus::FallbackToWallpaper(
            "Grant Screen Recording permission in System Settings to enable Live screen".into(),
        );
        ru.status.backdrop_status = en.status.backdrop_status.clone();
        assert!(en.liquid_glass_status_hint().contains("Screen Recording permission"));
        assert!(ru.liquid_glass_status_hint().contains("Запись экрана"));

        en.status.backdrop_status =
            BackdropStatus::FallbackToWallpaper("ScreenCaptureKit stream failed (-3801)".into());
        ru.status.backdrop_status = en.status.backdrop_status.clone();
        assert!(en.liquid_glass_status_hint().contains("ScreenCaptureKit"));
        assert!(ru.liquid_glass_status_hint().contains("ScreenCaptureKit"));
    }
}
