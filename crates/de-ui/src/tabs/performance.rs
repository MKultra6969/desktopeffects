//! Performance tab, open-windows picker and monitor rows.

use de_core::config::FullscreenAction;
use de_core::presets::PresetKind;
use de_core::types::PaceMode;
use iced::widget::{column, pick_list, row, text};
use iced::{Alignment, Element, Length};

use crate::state::{FullscreenChoice, Message, PresetChoice, SettingsApp, SwitchId};
use crate::theme::{Kind, TEXT_PRIMARY, pick_list_style, styled_menu};
use crate::widgets::{
    btn, control_row, fps_segments, group, hint, label_block, list_editor, segmented, slider_row,
    small_btn, stacked,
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
                "Saves power: 24–30 FPS while idle, ramping up smoothly when you move the mouse.",
                "Экономит ресурсы: 24–30 FPS в покое и плавно ускоряется при движении мыши.",
            ),
            PaceMode::Fixed => self.t(
                "Always renders at the maximum selected frame rate.",
                "Всегда рисует с максимальной выбранной частотой кадров.",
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
            pace_hint = format!("{pace_hint} {} {pace}.", self.t("Now:", "Сейчас:"));
        }

        let frame_rate: Vec<Element<'_, Message>> = vec![
            stacked(
                label_block(
                    self.t("Frame pacing", "Режим частоты кадров"),
                    pace_hint,
                    true,
                ),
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
                label_block(
                    self.t("FPS limit", "Ограничение FPS"),
                    self.t(
                        "Cap frame rate to lower GPU load, or leave uncapped.",
                        "Ограничьте частоту кадров, чтобы снизить нагрузку на видеокарту.",
                    ),
                    true,
                ),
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
                        "When an app or game is fullscreen",
                        "Когда приложение или игра открыты на весь экран",
                    ),
                    self.t(
                        "Automatically free up your GPU during games or fullscreen video.",
                        "Автоматически освобождает видеокарту во время игр и видео на весь экран.",
                    ),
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
                            self.t("Keep running", "Не останавливать"),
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
                self.t("Keep running for these apps", "Не останавливать в этих приложениях"),
                self.t(
                    "Effects stay active even when these apps are fullscreen.",
                    "Эффекты продолжат работать, даже если эти приложения развёрнуты на весь экран.",
                ),
                self.t("App name, e.g. mpv or firefox", "Имя приложения, например mpv"),
                self.t("Add", "Добавить"),
                &self.blacklist_input,
                Message::BlacklistInputChanged,
                Message::AddBlacklistEntry,
                &p.fullscreen_blacklist,
                Message::RemoveBlacklistEntry,
            ),
            list_editor(
                self.t("Always pause for these apps", "Всегда ставить на паузу"),
                self.t(
                    "Helpful for borderless windowed games that aren't detected as fullscreen.",
                    "Полезно для игр в окне без рамки, которые система не считает полноэкранными.",
                ),
                self.t(
                    "App name, e.g. steam_app_1234",
                    "Имя приложения, например steam_app_1234",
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
        let presets: Vec<PresetChoice> = PresetKind::BUILTINS
            .iter()
            .copied()
            .map(PresetChoice)
            .collect();
        let battery: Vec<Element<'_, Message>> = vec![
            self.toggle_row(
                SwitchId::BatterySaver,
                self.t("Save battery", "Экономить заряд батареи"),
                self.t(
                    "Switch to a lighter graphics preset when running on battery.",
                    "Автоматически переключаться на более лёгкий профиль при работе от батареи.",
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
                self.t(
                    "Show a notification when battery saver lowers quality.",
                    "Показывать системное уведомление при переходе в экономный режим.",
                ),
                p.battery_notify,
                Message::BatteryNotifyToggled,
                saver,
            ),
        ];

        column![
            group(
                self.t("Frame rate & smoothness", "Плавность и нагрузка"),
                frame_rate,
            ),
            group(
                self.t("Fullscreen apps & games", "Полноэкранные приложения и игры"),
                fullscreen,
            ),
            group(
                self.t("Privacy & system", "Система и приватность"),
                vec![
                    self.toggle_row(
                        SwitchId::ShowInScreenshots,
                        self.t(
                            "Show in screenshots and recordings",
                            "Показывать на скриншотах и записи экрана",
                        ),
                        self.t(
                            "Supported on KWin (KDE), Windows, and macOS. Disables Live screen glass optics while on.",
                            "Работает в KWin (KDE), Windows и macOS. Пока включено, режим «Живой экран» в оптике стекла недоступен.",
                        ),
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
                        self.t(
                            "Stops rendering while your computer is locked.",
                            "Приостанавливает эффекты, пока компьютер заблокирован.",
                        ),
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
                    self.t("Currently open apps", "Открытые сейчас приложения"),
                    self.t(
                        "Click a button to add an open app to one of the lists above.",
                        "Нажмите кнопку, чтобы добавить открытое приложение в нужный список выше.",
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
        .spacing(6);

        if self.open_window_classes.is_empty() {
            col = col.push(hint(if self.daemon_connected {
                self.t("No open app windows found.", "Открытых окон приложений не найдено.")
            } else {
                self.t(
                    "Available while DesktopEffects is running.",
                    "Появится, когда эффекты запущены.",
                )
            }));
        }
        let blacklist = &self.config.performance.fullscreen_blacklist;
        let whitelist = &self.config.performance.fullscreen_whitelist;
        for class in &self.open_window_classes {
            let in_blacklist = blacklist.iter().any(|x| x.eq_ignore_ascii_case(class));
            let in_whitelist = whitelist.iter().any(|x| x.eq_ignore_ascii_case(class));
            col = col.push(
                row![
                    text(class)
                        .size(13)
                        .color(TEXT_PRIMARY)
                        .width(Length::Fill)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    small_btn(
                        if in_blacklist {
                            self.t("✓ Keep running", "✓ В исключениях")
                        } else {
                            self.t("Keep running", "В исключения")
                        },
                        (!in_blacklist).then(|| Message::AddWindowClassFromPicker(class.clone())),
                    ),
                    small_btn(
                        if in_whitelist {
                            self.t("✓ Always pause", "✓ Всегда на паузе")
                        } else {
                            self.t("Always pause", "Всегда на паузе")
                        },
                        (!in_whitelist).then(|| Message::AddWindowClassToWhitelist(class.clone())),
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
                "Connected monitors appear here while DesktopEffects is running.",
                "Список подключённых мониторов появится, когда эффекты запущены.",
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
