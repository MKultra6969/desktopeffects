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
                "Сосульки",
                vec![
                    self.toggle_row(
                        SwitchId::Icicles,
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
                        SwitchId::Frost,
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
                        SwitchId::TimeOfDay,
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
}
