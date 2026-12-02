//! Atmosphere tab.

use iced::Element;
use iced::widget::column;

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::widgets::{group, slider_row};

impl SettingsApp {
    pub(crate) fn view_atmosphere(&self) -> Element<'_, Message> {
        let a = &self.config.atmosphere;

        column![
            group(
                self.t("Icicles", "Сосульки"),
                vec![
                    self.toggle_row(
                        SwitchId::Icicles,
                        self.t("Window icicles", "Сосульки на окнах"),
                        self.t(
                            "Break when a window moves sharply.",
                            "Ломаются при резком движении окна.",
                        ),
                        a.icicles_enabled,
                        Message::IciclesToggled,
                        true,
                    ),
                    slider_row(
                        self.t("Maximum length", "Максимальная длина"),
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
                self.t("Frost", "Иней"),
                vec![
                    self.toggle_row(
                        SwitchId::Frost,
                        self.t("Screen-edge frost", "Иней по краям экрана"),
                        "",
                        a.frost_enabled,
                        Message::FrostToggled,
                        true,
                    ),
                    slider_row(
                        self.t("Density", "Плотность"),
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
                self.t("Blizzard and lighting", "Вьюга и освещение"),
                vec![
                    slider_row(
                        self.t("Blizzard", "Вьюга"),
                        self.t(
                            "Snow haze over the whole screen.",
                            "Снежная мгла поверх всего экрана.",
                        ),
                        percent(a.fog_blizzard_intensity),
                        0.0..=1.0,
                        a.fog_blizzard_intensity,
                        0.02,
                        Message::FogIntensityChanged,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::TimeOfDay,
                        self.t("Time-of-day tint", "Оттенок по времени суток"),
                        self.t(
                            "Warmer at dawn and dusk, colder at night.",
                            "Теплее на рассвете и закате, холоднее ночью.",
                        ),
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
}
