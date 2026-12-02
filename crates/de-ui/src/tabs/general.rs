//! General tab: scene selection, presets and mixing.

use de_core::presets::{PresetKind, PresetTable};
use de_core::types::{GnomeExtensionStatus, SceneMode};
use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Font, Length};

use crate::format::format_thousands;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::theme::{
    BG_CONTROL, BORDER_SUBTLE, TEXT_PRIMARY, TEXT_SECONDARY, SEMIBOLD, fill_style,
    list_button_style, card_style,
};
use crate::widgets::{divider, radio_mark, segmented, titled, group, hint, label_block, value_row};

impl SettingsApp {
    pub(crate) fn view_general(&self) -> Element<'_, Message> {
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
        let modified = self.derived.preset_modified;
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

        let autostart_supported = cfg!(any(target_os = "linux", target_os = "windows"));
        let autostart_hint = if !autostart_supported {
            "Пока доступно только в Linux и Windows.".to_string()
        } else {
            self.autostart_error
                .clone()
                .unwrap_or_else(|| "Эффект появится сразу после входа в систему.".to_string())
        };

        column![
            titled("Режим", mode),
            titled("Качество графики", quality),
            group(
                "Запуск",
                vec![self.toggle_row(
                    SwitchId::Autostart,
                    "Запускать при входе в систему",
                    autostart_hint,
                    self.autostart,
                    Message::AutostartToggled,
                    autostart_supported,
                )],
            ),
            group("Состояние", status_rows),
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
}
