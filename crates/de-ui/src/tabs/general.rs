//! General tab: weather mode, graphics quality, startup, updates, and live status.

use de_core::presets::{PresetKind, PresetTable};
use de_core::types::{GnomeExtensionStatus, SceneMode, UpdateStatus};
use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Font, Length};

use crate::format::format_thousands;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::theme::{
    BG_CONTROL, BORDER_SUBTLE, Kind, SEMIBOLD, TEXT_PRIMARY, TEXT_SECONDARY, card_style,
    fill_style, list_button_style,
};
use crate::widgets::{
    btn, control_row, divider, group, hint, label_block, radio_mark, segmented, titled, value_row,
};

impl SettingsApp {
    pub(crate) fn view_general(&self) -> Element<'_, Message> {
        let scene = &self.config.scene;
        let mode = segmented(
            vec![
                (
                    self.t("Snow", "Снег"),
                    !scene.mix_enabled && scene.primary == SceneMode::Snow,
                    Message::SceneSelected(SceneMode::Snow),
                ),
                (
                    self.t("Rain", "Дождь"),
                    !scene.mix_enabled && scene.primary == SceneMode::Rain,
                    Message::SceneSelected(SceneMode::Rain),
                ),
                (
                    self.t("Snow + rain", "Снег и дождь"),
                    scene.mix_enabled,
                    Message::MixToggled(true),
                ),
            ],
            true,
        );

        let table = PresetTable::builtin();
        let modified = self.derived.preset_modified;
        let last = PresetKind::BUILTINS.len() - 1;
        let mut presets = column![];
        for (i, &preset) in PresetKind::BUILTINS.iter().enumerate() {
            if i > 0 {
                presets = presets.push(divider());
            }
            presets = presets.push(self.preset_row(preset, table, i == 0, i == last, modified));
        }
        let mut quality =
            column![container(presets).style(card_style).width(Length::Fill)].spacing(8);
        if self.config.active_preset == PresetKind::Custom {
            quality = quality.push(hint(self.t(
                "Custom settings are in use. Choose a preset to restore its ready-made values.",
                "Сейчас используются свои настройки. Выберите профиль, чтобы вернуть готовые значения.",
            )));
        }

        let autostart_supported = cfg!(any(
            target_os = "linux",
            target_os = "windows",
            target_os = "macos"
        ));
        let autostart_hint = if !autostart_supported {
            self.t(
                "Currently available on Linux, Windows, and macOS only.",
                "Пока доступно только в Linux, Windows и macOS.",
            )
            .to_string()
        } else {
            self.autostart_error.clone().unwrap_or_else(|| {
                self.t(
                    "Launch effects automatically when you sign in to your computer.",
                    "Эффект запустится сам сразу после входа в систему.",
                )
                .to_string()
            })
        };

        let updates_rows = self.update_card_rows();
        let status_rows = self.status_card_rows();

        column![
            titled(self.t("Weather on screen", "Погода на экране"), mode),
            titled(self.t("Graphics quality", "Качество графики"), quality),
            group(
                self.t("Startup", "Запуск"),
                vec![self.toggle_row(
                    SwitchId::Autostart,
                    self.t("Start at sign-in", "Запускать при входе в систему"),
                    autostart_hint,
                    self.autostart,
                    Message::AutostartToggled,
                    autostart_supported,
                )],
            ),
            group(self.t("Updates", "Обновления"), updates_rows),
            group(self.t("Status", "Состояние"), status_rows),
        ]
        .spacing(24)
        .into()
    }

    fn update_card_rows(&self) -> Vec<Element<'_, Message>> {
        let current = if self.daemon_connected && !self.status.app_version.is_empty() {
            &self.status.app_version
        } else {
            de_core::update::current_version()
        };
        let auto_on = self.config.updates.auto_update;
        let update_state = self.effective_update_status();

        let version_label = format!("{} v{current}", self.t("Version", "Версия"));
        let (status_hint, actions): (String, Element<'_, Message>) = match update_state {
            UpdateStatus::Idle => {
                let text = if auto_on {
                    self.t(
                        "Updates are checked automatically in the background.",
                        "Обновления проверяются автоматически в фоне.",
                    )
                } else {
                    self.t(
                        "Automatic updates are off. You can check manually anytime.",
                        "Автообновление выключено. Можно проверить вручную в любой момент.",
                    )
                };
                (
                    text.to_string(),
                    btn(
                        self.t("Check now", "Проверить"),
                        Kind::Secondary,
                        Some(Message::CheckForUpdates),
                    )
                    .into(),
                )
            }
            UpdateStatus::Checking => (
                self.t(
                    "Checking GitHub for a newer version…",
                    "Проверка новых версий на GitHub…",
                )
                .to_string(),
                btn(self.t("Checking…", "Проверка…"), Kind::Secondary, None).into(),
            ),
            UpdateStatus::UpToDate => (
                self.t(
                    "You're running the latest version.",
                    "Установлена самая свежая версия.",
                )
                .to_string(),
                btn(
                    self.t("Check again", "Проверить"),
                    Kind::Secondary,
                    Some(Message::CheckForUpdates),
                )
                .into(),
            ),
            UpdateStatus::Available {
                version,
                url,
                can_auto_install,
            } => {
                if can_auto_install {
                    let msg = match self.lang() {
                        de_core::types::Language::Eng => format!(
                            "Version v{version} is available and ready to install."
                        ),
                        de_core::types::Language::Rus => format!(
                            "Доступна версия v{version} — можно установить прямо сейчас."
                        ),
                    };
                    let buttons = row![
                        btn(
                            self.t("Release notes", "О релизе"),
                            Kind::Ghost,
                            Some(Message::OpenReleasePage(url)),
                        ),
                        btn(
                            self.t("Update now", "Обновить"),
                            Kind::Primary,
                            Some(Message::InstallUpdate),
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into();
                    (msg, buttons)
                } else {
                    let msg = match self.lang() {
                        de_core::types::Language::Eng => format!(
                            "Version v{version} is available. Installed system-wide — update via your package manager or download manually."
                        ),
                        de_core::types::Language::Rus => format!(
                            "Доступна версия v{version}. Приложение установлено в системный каталог — обновите через пакетный менеджер или вручную."
                        ),
                    };
                    let buttons = row![
                        btn(
                            self.t("Open release", "Открыть релиз"),
                            Kind::Secondary,
                            Some(Message::OpenReleasePage(url)),
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into();
                    (msg, buttons)
                }
            }
            UpdateStatus::Downloading { version } => {
                let msg = match self.lang() {
                    de_core::types::Language::Eng => format!("Downloading v{version}…"),
                    de_core::types::Language::Rus => format!("Скачивание v{version}…"),
                };
                (
                    msg,
                    btn(self.t("Updating…", "Обновление…"), Kind::Secondary, None).into(),
                )
            }
            UpdateStatus::Installing { version } => {
                let msg = match self.lang() {
                    de_core::types::Language::Eng => {
                        format!("Verifying checksum and installing v{version}…")
                    }
                    de_core::types::Language::Rus => {
                        format!("Проверка целостности и установка v{version}…")
                    }
                };
                (
                    msg,
                    btn(self.t("Installing…", "Установка…"), Kind::Secondary, None).into(),
                )
            }
            UpdateStatus::Restarting { version } => {
                let msg = match self.lang() {
                    de_core::types::Language::Eng => {
                        format!("Updated to v{version} — restarting effects…")
                    }
                    de_core::types::Language::Rus => {
                        format!("Обновлено до v{version} — перезапуск эффектов…")
                    }
                };
                (
                    msg,
                    btn(self.t("Restarting…", "Перезапуск…"), Kind::Secondary, None).into(),
                )
            }
            UpdateStatus::InstalledNeedsRestart { version } => {
                let msg = match self.lang() {
                    de_core::types::Language::Eng => format!(
                        "Updated to v{version}. New version will be used on next launch."
                    ),
                    de_core::types::Language::Rus => format!(
                        "Обновлено до v{version}. Новая версия запустится при следующем старте."
                    ),
                };
                (
                    msg,
                    btn(
                        self.t("Check again", "Проверить"),
                        Kind::Secondary,
                        Some(Message::CheckForUpdates),
                    )
                    .into(),
                )
            }
            UpdateStatus::Failed(err) => {
                let msg = format!(
                    "{} {err}",
                    self.t("Could not check or install update:", "Не удалось обновить:")
                );
                (
                    msg,
                    btn(
                        self.t("Retry", "Повторить"),
                        Kind::Secondary,
                        Some(Message::CheckForUpdates),
                    )
                    .into(),
                )
            }
        };

        vec![
            self.toggle_row(
                SwitchId::AutoUpdate,
                self.t("Automatic updates", "Автоматическое обновление"),
                self.t(
                    "Download and install new releases automatically. Turn off to update only manually.",
                    "Автоматически скачивать и устанавливать новые версии. Выключите, чтобы обновлять только вручную.",
                ),
                auto_on,
                Message::AutoUpdateToggled,
                true,
            ),
            control_row(version_label, status_hint, actions, true),
        ]
    }

    fn status_card_rows(&self) -> Vec<Element<'_, Message>> {
        if !self.daemon_connected {
            return vec![label_block(
                self.t("Effects are not running", "Эффекты не запущены"),
                self.t(
                    "Launch DesktopEffects to see changes live. Saved settings will apply on next start.",
                    "Запустите DesktopEffects, чтобы видеть изменения сразу. Сохранённые настройки применятся при запуске.",
                ),
                true,
            )];
        }

        let mut rows = vec![value_row(
            self.t("Display system", "Графическая система"),
            self.status.backend.display_name().to_string(),
        )];
        let gnome = match &self.status.gnome_extension_status {
            GnomeExtensionStatus::NotApplicable => None,
            GnomeExtensionStatus::Active => Some(self.t("Active", "Активно").to_string()),
            GnomeExtensionStatus::NeedsRelogin => Some(
                self.t("Sign out and back in required", "Нужно перезайти в систему")
                    .to_string(),
            ),
            GnomeExtensionStatus::NotInstalled => {
                Some(self.t("Not installed", "Не установлено").to_string())
            }
            GnomeExtensionStatus::Disabled => Some(self.t("Disabled", "Отключено").to_string()),
            GnomeExtensionStatus::Error(err) => {
                Some(format!("{} {err}", self.t("Error:", "Ошибка:")))
            }
        };
        if let Some(g) = gnome {
            rows.push(value_row(self.t("GNOME extension", "Расширение GNOME"), g));
        }
        rows.push(value_row(
            self.t("Glass optics", "Оптика стекла"),
            self.liquid_glass_status_short(),
        ));
        rows.push(value_row(
            self.t("Power", "Питание"),
            if self.status.on_battery {
                self.t("Battery", "Батарея")
            } else {
                self.t("AC power", "От сети")
            }
            .to_string(),
        ));
        rows.push(value_row(
            self.t("Fullscreen pause", "Пауза в полноэкранном режиме"),
            self.status
                .fullscreen_paused_by
                .clone()
                .unwrap_or_else(|| self.t("None", "Нет").to_string()),
        ));
        rows.push(control_row(
            self.t("Background app", "Фоновое приложение"),
            self.t(
                "Stop snow effects and quit DesktopEffects completely.",
                "Остановить эффекты и полностью закрыть DesktopEffects.",
            ),
            btn(
                self.t("Quit DesktopEffects", "Закрыть DesktopEffects"),
                Kind::Secondary,
                Some(Message::QuitDaemon),
            ),
            true,
        ));
        rows
    }

    pub(crate) fn preset_row<'a>(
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
            PresetKind::Pentium => self.t(
                "Minimum load — for older PCs",
                "Минимум нагрузки — для старых компьютеров",
            ),
            PresetKind::Low => self.t(
                "Light — laptops and integrated graphics",
                "Лёгкий — ноутбуки и встроенная графика",
            ),
            PresetKind::Mid => self.t(
                "Balanced — frost, icicles, and snow (recommended)",
                "Сбалансированный — иней, сосульки и снег (рекомендуется)",
            ),
            PresetKind::High => self.t(
                "High — blizzard haze and time-of-day lighting",
                "Высокий — вьюга и смена оттенка по времени суток",
            ),
            PresetKind::SuperMegaUltra => self.t(
                "Maximum — for powerful graphics cards",
                "Максимум — для мощных видеокарт",
            ),
            PresetKind::Custom => self.t("Custom settings", "Свои настройки"),
        };
        let fps = if q.target_max_fps == 0 {
            self.t("no FPS cap", "без лимита FPS").to_string()
        } else {
            format!("{} FPS", q.target_max_fps)
        };
        let specs = format!(
            "{} {} · {fps}",
            format_thousands(q.max_particles_per_monitor),
            self.t("particles", "частиц")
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
                container(
                    text(self.t("Modified", "Изменён"))
                        .size(11)
                        .color(TEXT_SECONDARY),
                )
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
}
