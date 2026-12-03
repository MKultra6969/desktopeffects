//! Atmosphere tab: icicles, screen-edge frost, desktop ice, blizzard haze, and lighting.

use de_core::types::DesktopIceStyle;
use iced::Element;
use iced::widget::{column, row};

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::theme::Kind;
use crate::widgets::{btn, control_row, group, label_block, segmented, slider_row, stacked};

impl SettingsApp {
    pub(crate) fn view_atmosphere(&self) -> Element<'_, Message> {
        let a = &self.config.atmosphere;
        let any_icicles = a.icicles_enabled || a.window_icicles_enabled;
        let icicles_live = any_icicles && self.daemon_connected;
        let ice_on = a.desktop_ice_enabled;
        let ice_live = ice_on && self.daemon_connected;

        column![
            group(
                self.t("Icicles", "Сосульки"),
                vec![
                    self.toggle_row(
                        SwitchId::Icicles,
                        self.t("Screen-edge icicles", "Сосульки на краю экрана"),
                        self.t(
                            "Hang from the top of the monitor; click or swipe to snap them off.",
                            "Свисают с верхнего края экрана; кликните или проведите мышью, чтобы сбить.",
                        ),
                        a.icicles_enabled,
                        Message::IciclesToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::WindowIcicles,
                        self.t("Window icicles", "Сосульки на окнах"),
                        self.t(
                            "Grow along the top edges of open windows.",
                            "Растут вдоль верхних кромок открытых окон.",
                        ),
                        a.window_icicles_enabled,
                        Message::WindowIciclesToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::IcicleDrops,
                        self.t("Melting drops", "Тающие капли"),
                        self.t(
                            "Water drips with tiny splashes from hanging icicles.",
                            "С сосулек периодически капает вода с небольшими брызгами.",
                        ),
                        a.icicle_drops_enabled,
                        Message::IcicleDropsToggled,
                        any_icicles,
                    ),
                    slider_row(
                        self.t("Maximum length", "Максимальная длина"),
                        "",
                        format!("{:.0} px", a.icicle_max_length_px),
                        6.0..=110.0,
                        a.icicle_max_length_px,
                        1.0,
                        Message::IcicleLengthChanged,
                        any_icicles,
                    ),
                    control_row(
                        self.t("Quick actions", "Действия с сосульками"),
                        self.t(
                            "Snap all icicles down at once or grow them back.",
                            "Сбросить все сосульки сразу или отрастить заново.",
                        ),
                        row![
                            btn(
                                self.t("Drop all", "Обрушить"),
                                Kind::Secondary,
                                icicles_live.then_some(Message::DropAllIcicles),
                            ),
                            btn(
                                self.t("Regrow", "Отрастить"),
                                Kind::Ghost,
                                icicles_live.then_some(Message::RegrowAllIcicles),
                            ),
                        ]
                        .spacing(8),
                        icicles_live,
                    ),
                ],
            ),
            group(
                self.t("Screen-edge frost", "Иней по краям экрана"),
                vec![
                    self.toggle_row(
                        SwitchId::Frost,
                        self.t("Edge frost", "Морозные узоры"),
                        self.t(
                            "Frost patterns form around the corners and borders of the screen.",
                            "Морозные узоры по углам и краям монитора.",
                        ),
                        a.frost_enabled,
                        Message::FrostToggled,
                        true,
                    ),
                    self.toggle_row(
                        SwitchId::DeepFrost,
                        self.t("Deep corner frost", "Сильное обледенение углов"),
                        self.t(
                            "Larger, denser frost patches creeping inward from the corners.",
                            "Более крупные и плотные морозные узоры в углах.",
                        ),
                        a.deep_corner_frost,
                        Message::DeepFrostToggled,
                        a.frost_enabled,
                    ),
                    self.toggle_row(
                        SwitchId::FrostMelt,
                        self.t("Melt frost with cursor", "Растапливать курсором"),
                        self.t(
                            "Hovering near the edges warms the frost and leaves a wet trail.",
                            "Наведение мыши согревает иней и оставляет след таяния.",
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
                self.t("Desktop ice", "Лёд на рабочем столе"),
                vec![
                    self.toggle_row(
                        SwitchId::DesktopIce,
                        self.t("Wallpaper ice", "Обледенение обоев"),
                        self.t(
                            "Frost covers your desktop wallpaper. Scratch it with the mouse; hold left click for deeper marks.",
                            "Тонкий лёд покрывает обои. Процарапывайте курсором; с зажатой ЛКМ — глубже.",
                        ),
                        a.desktop_ice_enabled,
                        Message::DesktopIceToggled,
                        true,
                    ),
                    stacked(
                        label_block(
                            self.t("Ice texture", "Текстура льда"),
                            "",
                            ice_on,
                        ),
                        segmented(
                            vec![
                                (
                                    self.t("Crystalline", "Кристаллы"),
                                    a.desktop_ice_style == DesktopIceStyle::Crystalline,
                                    Message::DesktopIceStyleChanged(DesktopIceStyle::Crystalline),
                                ),
                                (
                                    self.t("Frosted", "Матовый"),
                                    a.desktop_ice_style == DesktopIceStyle::Frosted,
                                    Message::DesktopIceStyleChanged(DesktopIceStyle::Frosted),
                                ),
                                (
                                    self.t("Cracked", "Трещины"),
                                    a.desktop_ice_style == DesktopIceStyle::Cracked,
                                    Message::DesktopIceStyleChanged(DesktopIceStyle::Cracked),
                                ),
                            ],
                            ice_on,
                        ),
                    ),
                    slider_row(
                        self.t("Ice density", "Плотность льда"),
                        "",
                        percent(a.desktop_ice_intensity),
                        0.0..=1.0,
                        a.desktop_ice_intensity,
                        0.02,
                        Message::DesktopIceIntensityChanged,
                        ice_on,
                    ),
                    slider_row(
                        self.t("Refreeze speed", "Скорость замерзания"),
                        self.t(
                            "How quickly scratched marks freeze back over.",
                            "Как быстро процарапанные следы снова затягиваются льдом.",
                        ),
                        percent(a.desktop_ice_refreeze_rate),
                        0.0..=0.5,
                        a.desktop_ice_refreeze_rate,
                        0.01,
                        Message::DesktopIceRefreezeChanged,
                        ice_on,
                    ),
                    self.toggle_row(
                        SwitchId::DesktopIceOnlyWinter,
                        self.t("Winter mode only", "Только со снегом"),
                        self.t(
                            "Automatically hide desktop ice when only rain is active.",
                            "Скрывать лёд на обоях, когда включён только дождь.",
                        ),
                        a.desktop_ice_only_winter,
                        Message::DesktopIceOnlyWinterToggled,
                        ice_on,
                    ),
                    control_row(
                        self.t("Scratched ice", "Обновить слой льда"),
                        self.t(
                            "Clear all scratches and freeze the desktop fresh.",
                            "Убрать все царапины и заново заморозить обои.",
                        ),
                        btn(
                            self.t("Reset ice", "Обновить лёд"),
                            Kind::Secondary,
                            ice_live.then_some(Message::ResetDesktopIce),
                        ),
                        ice_live,
                    ),
                ],
            ),
            group(
                self.t("Blizzard and lighting", "Вьюга и освещение"),
                vec![
                    slider_row(
                        self.t("Blizzard haze", "Снежная дымка"),
                        self.t(
                            "Light snow mist drifting across the whole screen.",
                            "Лёгкая снежная пелена поверх всего экрана.",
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
                            "Subtle warm glow at dawn and dusk, cooler blue tone at night.",
                            "Мягкий тёплый оттенок на рассвете и закате, прохладный — ночью.",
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
