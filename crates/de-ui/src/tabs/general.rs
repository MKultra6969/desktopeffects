//! General tab: scene selection, presets and mixing.

use de_core::presets::{PresetKind, PresetTable};
use de_core::types::{GnomeExtensionStatus, SceneMode};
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

        let status_rows: Vec<Element<'_, Message>> = if !self.daemon_connected {
            vec![label_block(
                self.t("Daemon not running", "Демон не запущен"),
                self.t(
                    "Saved settings will apply on the next launch.",
                    "Сохранённые настройки применятся при следующем запуске.",
                ),
                true,
            )]
        } else {
            let mut rows = vec![];
            let current = if self.status.app_version.is_empty() {
                de_core::update::current_version()
            } else {
                &self.status.app_version
            };
            let version_text = if self.status.update_available {
                match &self.status.latest_version {
                    Some(latest) => format!("{current} → v{latest}"),
                    None => format!(
                        "{current} · {}",
                        self.t("update available", "доступно обновление")
                    ),
                }
            } else {
                current.to_string()
            };
            rows.push(value_row(self.t("Version", "Версия"), version_text));
            if self.status.update_available
                && let Some(url) = self.status.update_url.clone()
            {
                rows.push(control_row(
                    self.t("Update", "Обновление"),
                    self.t(
                        "A newer release is available on GitHub.",
                        "На GitHub доступен новый релиз.",
                    ),
                    btn(
                        self.t("Open release", "Открыть релиз"),
                        Kind::Secondary,
                        Some(Message::OpenReleasePage(url)),
                    ),
                    true,
                ));
            }
            rows.push(value_row(
                self.t("Environment", "Окружение"),
                self.status.backend.display_name().to_string(),
            ));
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
            rows.push(value_row("Liquid Glass", self.liquid_glass_status_short()));
            rows.push(value_row(
                self.t("Power", "Питание"),
                if self.status.on_battery {
                    self.t("Battery", "Батарея")
                } else {
                    self.t("AC", "Сеть")
                }
                .to_string(),
            ));
            rows.push(value_row(
                self.t(
                    "Paused by fullscreen window",
                    "Пауза из-за полноэкранного окна",
                ),
                self.status
                    .fullscreen_paused_by
                    .clone()
                    .unwrap_or_else(|| self.t("None", "Нет").to_string()),
            ));
            rows
        };

        let autostart_supported = cfg!(any(target_os = "linux", target_os = "windows"));
        let autostart_hint = if !autostart_supported {
            self.t(
                "Currently available on Linux and Windows only.",
                "Пока доступно только в Linux и Windows.",
            )
            .to_string()
        } else {
            self.autostart_error.clone().unwrap_or_else(|| {
                self.t(
                    "The effect starts right after you sign in.",
                    "Эффект появится сразу после входа в систему.",
                )
                .to_string()
            })
        };

        column![
            titled(self.t("Mode", "Режим"), mode),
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
            group(self.t("Status", "Состояние"), status_rows),
        ]
        .spacing(24)
        .into()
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
            PresetKind::Pentium => self.t("Weak computers", "Слабые компьютеры"),
            PresetKind::Low => self.t(
                "Laptops and integrated graphics",
                "Ноутбуки и встроенная графика",
            ),
            PresetKind::Mid => self.t("Balanced: frost and icicles", "Баланс: иней и сосульки"),
            PresetKind::High => self.t(
                "Powerful computers, blizzard and tint",
                "Мощные компьютеры, вьюга и оттенок",
            ),
            PresetKind::SuperMegaUltra => self.t("Maximum quality", "Максимальное качество"),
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
