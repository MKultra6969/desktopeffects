//! Performance tab, open-windows picker and monitor rows.

use de_core::config::FullscreenAction;
use de_core::presets::PresetKind;
use de_core::types::PaceMode;
use iced::widget::{column, pick_list, row, text};
use iced::{Alignment, Element, Length};

use crate::state::{Message, SettingsApp, PresetChoice, FullscreenChoice, SwitchId};
use crate::theme::{TEXT_PRIMARY, Kind, pick_list_style, styled_menu};
use crate::widgets::{
    btn, small_btn, segmented, fps_segments, group, hint, label_block, stacked, control_row,
    slider_row, list_editor,
};

impl SettingsApp {
    pub(crate) fn view_performance(&self) -> Element<'_, Message> {
        let p = &self.config.performance;
        let fs_choice = match p.fullscreen_action {
            FullscreenAction::Pause => FullscreenChoice::Pause,
            FullscreenAction::ReduceFps(_) => FullscreenChoice::ReduceFps,
            FullscreenAction::Ignore => FullscreenChoice::Ignore,
        };

        let mut pace_hint = match p.pace_mode {
            PaceMode::Adaptive => self.t(
                "24–30 FPS at rest, up to monitor refresh while moving.",
                "В покое 24–30 FPS, при движении — до частоты монитора.",
            ),
            PaceMode::Fixed => self.t(
                "Always maximum frame rate.",
                "Всегда максимальная частота кадров.",
            ),
        }
        .to_string();
        if self.daemon_connected && !self.status.current_pace.is_empty() {
            let pace = match self.status.current_pace.as_str() {
                "Calm" => self.t("Calm", "Спокойно"),
                "Lively" => self.t("Lively", "Активно"),
                "Interactive" => self.t("Interactive", "Максимум"),
                "Fixed" => self.t("Fixed", "Фиксированный"),
                other => other,
            };
            pace_hint = format!(
                "{pace_hint} {} {pace}.",
                self.t("Now:", "Сейчас:")
            );
        }

        let frame_rate: Vec<Element<'_, Message>> = vec![
            stacked(
                label_block(self.t("Mode", "Режим"), pace_hint, true),
                segmented(
                    vec![
                        (
                            self.t("Adaptive", "Адаптивный"),
                            p.pace_mode == PaceMode::Adaptive,
                            Message::PaceModeSelected(PaceMode::Adaptive),
                        ),
                        (
                            self.t("Fixed", "Фиксированный"),
                            p.pace_mode == PaceMode::Fixed,
                            Message::PaceModeSelected(PaceMode::Fixed),
                        ),
                    ],
                    true,
                ),
            ),
            stacked(
                label_block(self.t("FPS limit", "Ограничение FPS"), "", true),
                fps_segments(
                    p.fps_cap,
                    Message::FpsCapChanged,
                    (self.t("No limit", "Без лимита"), 0),
                    true,
                    true,
                ),
            ),
        ];

        let reduce_fps = match p.fullscreen_action {
            FullscreenAction::ReduceFps(fps) => fps,
            _ => 15,
        };
        let fullscreen: Vec<Element<'_, Message>> = vec![
            stacked(
                label_block(
                    self.t(
                        "When an app is fullscreen",
                        "Когда приложение развёрнуто на весь экран",
                    ),
                    "",
                    true,
                ),
                segmented(
                    vec![
                        (
                            self.t("Pause", "Пауза"),
                            fs_choice == FullscreenChoice::Pause,
                            Message::FullscreenModeSelected(FullscreenChoice::Pause),
                        ),
                        (
                            self.t("Reduce FPS", "Снизить FPS"),
                            fs_choice == FullscreenChoice::ReduceFps,
                            Message::FullscreenModeSelected(FullscreenChoice::ReduceFps),
                        ),
                        (
                            self.t("Do nothing", "Ничего не делать"),
                            fs_choice == FullscreenChoice::Ignore,
                            Message::FullscreenModeSelected(FullscreenChoice::Ignore),
                        ),
                    ],
                    true,
                ),
            ),
            slider_row(
                self.t("Fullscreen FPS", "FPS в полноэкранном режиме"),
                "",
                format!("{reduce_fps} FPS"),
                5.0..=60.0,
                reduce_fps as f32,
                1.0,
                |v| Message::FullscreenReduceFpsChanged(v.round() as u32),
                fs_choice == FullscreenChoice::ReduceFps,
            ),
            list_editor(
                self.t("Exceptions", "Исключения"),
                self.t(
                    "The effect keeps running for these apps.",
                    "Для этих приложений эффект не останавливается.",
                ),
                self.t("Window class, e.g. mpv", "Класс окна, например mpv"),
                self.t("Add", "Добавить"),
                &self.blacklist_input,
                Message::BlacklistInputChanged,
                Message::AddBlacklistEntry,
                &p.fullscreen_blacklist,
                Message::RemoveBlacklistEntry,
            ),
            list_editor(
                self.t("Always pause", "Всегда ставить на паузу"),
                self.t(
                    "For example, borderless windowed games that aren't detected as fullscreen.",
                    "Например, игры в окне без рамки, которые не считаются полноэкранными.",
                ),
                self.t(
                    "Window class, e.g. steam_app_1234",
                    "Класс окна, например steam_app_1234",
                ),
                self.t("Add", "Добавить"),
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
                SwitchId::BatterySaver,
                self.t("Save battery", "Экономить заряд"),
                self.t(
                    "Switch to a lighter preset on battery.",
                    "На батарее переключаться на более лёгкий профиль.",
                ),
                saver,
                Message::BatterySaverToggled,
                true,
            ),
            control_row(
                self.t("Battery preset", "Профиль на батарее"),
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
                SwitchId::BatteryNotify,
                self.t("Notify on switch", "Уведомлять о переключении"),
                "",
                p.battery_notify,
                Message::BatteryNotifyToggled,
                saver,
            ),
        ];

        column![
            group(self.t("Frame rate", "Частота кадров"), frame_rate),
            group(
                self.t("Fullscreen apps", "Полноэкранные приложения"),
                fullscreen,
            ),
            group(
                self.t("System", "Система"),
                vec![
                    self.toggle_row(
                        SwitchId::ShowInScreenshots,
                        self.t(
                            "Show in screenshots and screen recordings",
                            "Показывать на скриншотах и записи экрана",
                        ),
                        self.t("Works on KWin and Windows.", "Работает в KWin и Windows."),
                        p.show_in_screenshots,
                        Message::ShowInScreenshotsToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::PauseOnScreenLock,
                        self.t(
                            "Pause when the screen is locked",
                            "Пауза при блокировке экрана",
                        ),
                        "",
                        p.pause_on_screen_lock,
                        Message::PauseOnScreenLockToggled,
                        true,
                    ),
                ],
            ),
            group(self.t("Battery", "Батарея"), battery),
            group(self.t("Monitors", "Мониторы"), self.monitor_rows()),
        ]
        .spacing(24)
        .into()
    }

    pub(crate) fn open_windows_picker(&self) -> Element<'_, Message> {
        let mut col = column![
            row![
                label_block(
                    self.t("Open windows", "Открытые окна"),
                    self.t(
                        "Add an app to one of the lists above.",
                        "Добавьте приложение в один из списков выше.",
                    ),
                    true,
                ),
                btn(
                    self.t("Refresh", "Обновить"),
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
                self.t("The list is empty.", "Список пуст.")
            } else {
                self.t(
                    "Available while the daemon is running.",
                    "Доступно, когда демон запущен.",
                )
            }));
        }
        for class in &self.open_window_classes {
            col = col.push(
                row![
                    text(class)
                        .size(13)
                        .color(TEXT_PRIMARY)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    small_btn(
                        self.t("Add to exceptions", "В исключения"),
                        Message::AddWindowClassFromPicker(class.clone()),
                    ),
                    small_btn(
                        self.t("Always pause", "Всегда на паузе"),
                        Message::AddWindowClassToWhitelist(class.clone()),
                    ),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            );
        }
        col.into()
    }

    pub(crate) fn monitor_rows(&self) -> Vec<Element<'_, Message>> {
        if self.derived.monitors.is_empty() {
            return vec![hint(self.t(
                "The monitor list appears while the daemon is running.",
                "Список мониторов появится, когда демон запущен.",
            ))];
        }

        self.derived
            .monitors
            .iter()
            .map(|m| {
                let toggle_name = m.name.clone();
                let fps_name = m.name.clone();
                stacked(
                    self.toggle_row(
                        SwitchId::Monitor(m.name.clone()),
                        m.name.clone(),
                        m.about.clone(),
                        m.enabled,
                        move |v| Message::MonitorToggled(toggle_name.clone(), v),
                        true,
                    ),
                    fps_segments(
                        m.fps_override,
                        move |v| Message::MonitorFpsCapChanged(fps_name.clone(), v),
                        (self.t("Same as global", "Как везде"), 0),
                        false,
                        m.enabled,
                    ),
                )
            })
            .collect()
    }
}
