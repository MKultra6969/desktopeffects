//! Drifts and input tab.

use iced::Element;
use iced::widget::column;

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::widgets::{group, hint, slider_row};

impl SettingsApp {
    pub(crate) fn view_drifts_and_input(&self) -> Element<'_, Message> {
        let s = &self.config.snow;
        let on = self.config.scene.has_snow();

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(true));
        }
        page.push(group(
            "Накопление",
            vec![
                slider_row(
                    "Скорость накопления",
                    "",
                    format!("{:.2}×", s.accumulation_rate),
                    0.0..=2.5,
                    s.accumulation_rate,
                    0.05,
                    Message::AccumulationChanged,
                    on,
                ),
                slider_row(
                    "Максимальная высота",
                    "",
                    format!("{:.0} px", s.max_drift_height_px),
                    0.0..=80.0,
                    s.max_drift_height_px,
                    1.0,
                    Message::MaxDriftChanged,
                    on,
                ),
                slider_row(
                    "Осыпание с краёв",
                    "",
                    percent(s.avalanche_rate),
                    0.0..=2.0,
                    s.avalanche_rate,
                    0.05,
                    Message::AvalancheChanged,
                    on,
                ),
                slider_row(
                    "Таяние",
                    "",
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
            "Курсор и окна",
            vec![
                slider_row(
                    "Радиус курсора",
                    "",
                    format!("{:.0} px", s.cursor_radius_px),
                    0.0..=250.0,
                    s.cursor_radius_px,
                    5.0,
                    Message::CursorRadiusChanged,
                    on,
                ),
                slider_row(
                    "Сила курсора",
                    "",
                    format!("{:.2}×", s.cursor_force),
                    0.0..=3.0,
                    s.cursor_force,
                    0.05,
                    Message::CursorForceChanged,
                    on,
                ),
                slider_row(
                    "Стряхивание окном",
                    "Сколько снега слетает при перемещении окна.",
                    format!("{:.2}×", s.window_shake_sensitivity),
                    0.0..=3.0,
                    s.window_shake_sensitivity,
                    0.05,
                    Message::ShakeSensitivityChanged,
                    on,
                ),
                hint("Снежок: Shift или ПКМ по сугробу; на KDE Wayland — Meta+Shift+B."),
            ],
        ))
        .push(group(
            "Вид",
            vec![
                self.toggle_row(
                    SwitchId::RoundedCorners,
                    "Скруглённые углы окон",
                    "Снег повторяет форму углов.",
                    s.rounded_corners,
                    Message::RoundedCornersToggled,
                    on,
                ),
                slider_row(
                    "Радиус скругления",
                    "",
                    format!("{:.0} px", s.corner_radius_px),
                    0.0..=18.0,
                    s.corner_radius_px,
                    1.0,
                    Message::CornerRadiusChanged,
                    on && s.rounded_corners,
                ),
                self.toggle_row(
                    SwitchId::DriftSparkles,
                    "Блеск на сугробах",
                    "Редкие искры на гребнях.",
                    s.drift_sparkles,
                    Message::DriftSparklesToggled,
                    on,
                ),
                self.toggle_row(
                    SwitchId::WallpaperTint,
                    "Тени в цвет обоев",
                    "Тени сугробов берут оттенок обоев.",
                    s.wallpaper_shadow_tint,
                    Message::WallpaperShadowTintToggled,
                    on,
                ),
            ],
        ))
        .into()
    }
}
