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
            self.t("Accumulation", "Накопление"),
            vec![
                slider_row(
                    self.t("Accumulation rate", "Скорость накопления"),
                    "",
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
                    "",
                    percent(s.avalanche_rate),
                    0.0..=2.0,
                    s.avalanche_rate,
                    0.05,
                    Message::AvalancheChanged,
                    on,
                ),
                slider_row(
                    self.t("Melting", "Таяние"),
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
            self.t("Cursor and windows", "Курсор и окна"),
            vec![
                slider_row(
                    self.t("Cursor radius", "Радиус курсора"),
                    "",
                    format!("{:.0} px", s.cursor_radius_px),
                    0.0..=250.0,
                    s.cursor_radius_px,
                    5.0,
                    Message::CursorRadiusChanged,
                    on,
                ),
                slider_row(
                    self.t("Cursor force", "Сила курсора"),
                    "",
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
                        "How much snow falls off when a window moves.",
                        "Сколько снега слетает при перемещении окна.",
                    ),
                    format!("{:.2}×", s.window_shake_sensitivity),
                    0.0..=3.0,
                    s.window_shake_sensitivity,
                    0.05,
                    Message::ShakeSensitivityChanged,
                    on,
                ),
                self.toggle_row(
                    SwitchId::Snowballs,
                    self.t("Snowballs", "Снежки"),
                    self.t(
                        "Sculpt a snowball from a drift and throw it.",
                        "Слепите снежок из сугроба и бросьте его.",
                    ),
                    s.snowballs_enabled,
                    Message::SnowballsToggled,
                    on,
                ),
                hint(self.t(
                    "Hold Shift or right-click a drift, release to throw; a quick flick also throws. On KDE Wayland use Meta+Shift+B.",
                    "Удерживайте Shift или ПКМ на сугробе, отпустите для броска; быстрый взмах тоже бросает. В KDE Wayland — Meta+Shift+B.",
                )),
            ],
        ))
        .push(group(
            self.t("Appearance", "Вид"),
            vec![
                self.toggle_row(
                    SwitchId::RoundedCorners,
                    self.t("Rounded window corners", "Скруглённые углы окон"),
                    self.t(
                        "Snow follows the corner shape.",
                        "Снег повторяет форму углов.",
                    ),
                    s.rounded_corners,
                    Message::RoundedCornersToggled,
                    on,
                ),
                slider_row(
                    self.t("Corner radius", "Радиус скругления"),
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
                    self.t("Drift sparkle", "Блеск на сугробах"),
                    self.t("Occasional sparks on the crests.", "Редкие искры на гребнях."),
                    s.drift_sparkles,
                    Message::DriftSparklesToggled,
                    on,
                ),
                self.toggle_row(
                    SwitchId::WallpaperTint,
                    self.t("Wallpaper-tinted shadows", "Тени в цвет обоев"),
                    self.t(
                        "Drift shadows take the wallpaper's tint.",
                        "Тени сугробов берут оттенок обоев.",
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
