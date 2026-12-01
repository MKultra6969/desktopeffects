//! Performance tab, open-windows picker and monitor rows.

use std::collections::{BTreeSet, HashMap};

use de_core::config::FullscreenAction;
use de_core::presets::PresetKind;
use de_core::types::{MonitorInfo, PaceMode};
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
                SwitchId::BatterySaver,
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
                SwitchId::BatteryNotify,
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
                        SwitchId::ShowInScreenshots,
                        "Показывать на скриншотах и записи экрана",
                        "Работает в KWin и Windows.",
                        p.show_in_screenshots,
                        Message::ShowInScreenshotsToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::PauseOnScreenLock,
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

    pub(crate) fn open_windows_picker(&self) -> Element<'_, Message> {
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

    pub(crate) fn monitor_rows(&self) -> Vec<Element<'_, Message>> {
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
                    SwitchId::Monitor(name.clone()),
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
