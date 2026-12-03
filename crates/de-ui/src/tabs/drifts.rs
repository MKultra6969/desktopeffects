//! Drifts and input tab.

use iced::Element;
use iced::widget::column;

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::widgets::{group, hint_enabled, slider_row, stacked};

impl SettingsApp {
    pub(crate) fn view_drifts_and_input(&self) -> Element<'_, Message> {
        let s = &self.config.snow;
        let on = self.config.scene.has_snow();

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(true));
        }
        page.push(group(
            self.t("Snowdrifts", "Сугробы"),
            vec![
                slider_row(
                    self.t("Accumulation speed", "Скорость накопления"),
                    self.t(
                        "How quickly snow piles up on window tops and the screen edge.",
                        "Как быстро снег собирается на окнах и внизу экрана.",
                    ),
                    format!("{:.2}×", s.accumulation_rate),
                    0.0..=2.5,
                    s.accumulation_rate,
                    0.05,
                    Message::AccumulationChanged,
                    on,
                ),
                slider_row(
                    self.t("Maximum height", "Максимальная высота"),
                    "",
                    format!("{:.0} px", s.max_drift_height_px),
                    0.0..=80.0,
                    s.max_drift_height_px,
                    1.0,
                    Message::MaxDriftChanged,
                    on,
                ),
                slider_row(
                    self.t("Edge shedding", "Осыпание с краёв"),
                    self.t(
                        "How easily tall drifts slide off window corners.",
                        "Как активно высокие сугробы скатываются с краёв окон.",
                    ),
                    percent(s.avalanche_rate),
                    0.0..=2.0,
                    s.avalanche_rate,
                    0.05,
                    Message::AvalancheChanged,
                    on,
                ),
                slider_row(
                    self.t("Melting", "Таяние"),
                    self.t(
                        "How fast snowdrifts shrink over time.",
                        "Как быстро сугробы уменьшаются со временем.",
                    ),
                    percent(s.melt_rate),
                    0.0..=1.5,
                    s.melt_rate,
                    0.02,
                    Message::MeltRateChanged,
                    on,
                ),
            ],
        ))
        .push(group(
            self.t("Cursor and windows", "Курсор и окна"),
            vec![
                slider_row(
                    self.t("Cursor radius", "Радиус курсора"),
                    self.t(
                        "Area around the pointer that pushes snow aside.",
                        "Область вокруг мыши, которая раздувает снег.",
                    ),
                    format!("{:.0} px", s.cursor_radius_px),
                    0.0..=250.0,
                    s.cursor_radius_px,
                    5.0,
                    Message::CursorRadiusChanged,
                    on,
                ),
                slider_row(
                    self.t("Cursor force", "Сила курсора"),
                    self.t(
                        "How strongly moving the mouse scatters snowflakes.",
                        "Насколько сильно движение мыши разгоняет снежинки.",
                    ),
                    format!("{:.2}×", s.cursor_force),
                    0.0..=3.0,
                    s.cursor_force,
                    0.05,
                    Message::CursorForceChanged,
                    on,
                ),
                slider_row(
                    self.t("Window shake", "Стряхивание окном"),
                    self.t(
                        "How much snow falls off when you drag a window.",
                        "Сколько снега слетает при перемещении окна.",
                    ),
                    format!("{:.2}×", s.window_shake_sensitivity),
                    0.0..=3.0,
                    s.window_shake_sensitivity,
                    0.05,
                    Message::ShakeSensitivityChanged,
                    on,
                ),
                stacked(
                    self.toggle_row(
                        SwitchId::Snowballs,
                        self.t("Snowballs", "Снежки"),
                        self.t(
                            "Scoop a snowball from a drift and throw it across the screen.",
                            "Слепите снежок из сугроба и бросьте его через экран.",
                        ),
                        s.snowballs_enabled,
                        Message::SnowballsToggled,
                        on,
                    ),
                    hint_enabled(
                        self.t(
                            "Controls: hold Shift or right-click a drift, then release (or flick) to throw. On KDE Wayland use Meta+Shift+B.",
                            "Управление: зажмите Shift или ПКМ на сугробе и отпустите (или взмахните мышью). В KDE Wayland — Meta+Shift+B.",
                        ),
                        on && s.snowballs_enabled,
                    ),
                ),
            ],
        ))
        .push(group(
            self.t("Appearance", "Внешний вид"),
            vec![
                self.toggle_row(
                    SwitchId::RoundedCorners,
                    self.t("Rounded window corners", "Скруглённые углы окон"),
                    self.t(
                        "Snow caps curve smoothly along rounded window tops.",
                        "Снег плавно повторяет скруглённые углы окон.",
                    ),
                    s.rounded_corners,
                    Message::RoundedCornersToggled,
                    on,
                ),
                slider_row(
                    self.t("Corner radius", "Радиус скругления"),
                    self.t(
                        "Match your desktop theme's window corners.",
                        "Подберите под скругление окон вашей темы.",
                    ),
                    format!("{:.0} px", s.corner_radius_px),
                    0.0..=18.0,
                    s.corner_radius_px,
                    1.0,
                    Message::CornerRadiusChanged,
                    on && s.rounded_corners,
                ),
                self.toggle_row(
                    SwitchId::DriftSparkles,
                    self.t("Drift sparkle", "Блеск на сугробах"),
                    self.t(
                        "Subtle crystal glints along snowdrift crests.",
                        "Лёгкие искорки света на гребнях сугробов.",
                    ),
                    s.drift_sparkles,
                    Message::DriftSparklesToggled,
                    on,
                ),
                self.toggle_row(
                    SwitchId::WallpaperTint,
                    self.t("Wallpaper-tinted shadows", "Тени в цвет обоев"),
                    self.t(
                        "Drift shadows softly match your desktop wallpaper.",
                        "Тени сугробов мягко подстраиваются под цвет обоев.",
                    ),
                    s.wallpaper_shadow_tint,
                    Message::WallpaperShadowTintToggled,
                    on,
                ),
            ],
        ))
        .into()
    }
}
