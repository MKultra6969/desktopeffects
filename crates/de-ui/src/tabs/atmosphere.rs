//! Atmosphere tab.

use iced::Element;
use iced::widget::{column, row};

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::theme::Kind;
use crate::widgets::{btn, group, slider_row};

impl SettingsApp {
    pub(crate) fn view_atmosphere(&self) -> Element<'_, Message> {
        let a = &self.config.atmosphere;

        column![
            group(
                self.t("Icicles", "Сосульки"),
                vec![
                    self.toggle_row(
                        SwitchId::Icicles,
                        self.t("Screen icicles", "Сосульки на краю экрана"),
                        self.t(
                            "Hang from the top screen edge; click or swipe to snap.",
                            "Свисают с верхнего края экрана; щёлкните или проведите, чтобы сбить.",
                        ),
                        a.icicles_enabled,
                        Message::IciclesToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::WindowIcicles,
                        self.t("Window icicles", "Сосульки на окнах"),
                        self.t(
                            "Grow along visible window top edges.",
                            "Растут по видимым верхним кромкам окон.",
                        ),
                        a.window_icicles_enabled,
                        Message::WindowIciclesToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::IcicleDrops,
                        self.t("Melting drops", "Тающие капли"),
                        self.t(
                            "Drips with water splashes.",
                            "Капают водой с брызгами.",
                        ),
                        a.icicle_drops_enabled,
                        Message::IcicleDropsToggled,
                        a.icicles_enabled,
                    ),
                    row![
                        btn(
                            self.t("Drop all icicles", "Обрушить сосульки"),
                            Kind::Secondary,
                            Some(Message::DropAllIcicles),
                        ),
                        btn(
                            self.t("Regrow", "Отрастить"),
                            Kind::Ghost,
                            Some(Message::RegrowAllIcicles),
                        ),
                    ]
                    .spacing(8)
                    .into(),
                    slider_row(
                        self.t("Maximum length", "Максимальная длина"),
                        "",
                        format!("{:.0} px", a.icicle_max_length_px),
                        6.0..=110.0,
                        a.icicle_max_length_px,
                        1.0,
                        Message::IcicleLengthChanged,
                        a.icicles_enabled || a.window_icicles_enabled,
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
                    self.toggle_row(
                        SwitchId::DesktopIce,
                        self.t("Ice-covered desktop", "Лёд на рабочем столе"),
                        self.t(
                            "Frost covers the wallpaper. Scratch it with the cursor; hold the left button for deeper marks.",
                            "Наледь на обоях. Шкрябайте курсором; с зажатой ЛКМ — глубже.",
                        ),
                        a.desktop_ice_enabled,
                        Message::DesktopIceToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::DeepFrost,
                        self.t("Deep corner frost", "Глубокое обледенение углов"),
                        self.t(
                            "Larger, denser frost patches in the corners.",
                            "Более крупные и плотные наледи в углах.",
                        ),
                        a.deep_corner_frost,
                        Message::DeepFrostToggled,
                        a.frost_enabled,
                    ),
                    self.toggle_row(
                        SwitchId::FrostMelt,
                        self.t("Melt frost with cursor", "Растапливать иней курсором"),
                        self.t(
                            "Warmth leaves a wet, melting trail.",
                            "Тепло курсора оставляет мокрый след таяния.",
                        ),
                        a.corner_frost_cursor_melt,
                        Message::FrostMeltToggled,
                        a.frost_enabled,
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
