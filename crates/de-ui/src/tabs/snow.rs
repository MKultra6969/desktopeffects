//! Snow physics tab.

use iced::widget::column;
use iced::{Element, Length};

use de_core::types::{SnowShape, SnowStyle};

use crate::format::{format_thousands, percent, wind_compass};
use crate::state::{Message, SettingsApp, SwitchId, wind_slider_pos};
use crate::widgets::{group, scale_hints, segmented, slider_row, slider_widget, wide_slider};

impl SettingsApp {
    pub(crate) fn view_snow_physics(&self) -> Element<'_, Message> {
        let s = &self.config.snow;
        let on = self.config.scene.has_snow();
        let max = self.config.quality.max_particles_per_monitor as f32;
        let approx_particles = (max * s.intensity).round().clamp(0.0, max) as u32;
        let deg = s.wind_direction_deg;
        let near = |target: f32| {
            let d = (deg - target).rem_euclid(360.0);
            d.min(360.0 - d) < 22.5
        };

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(true));
        }
        page.push(group(
            self.t("Snowflakes", "Снежинки"),
            vec![
                segmented(
                    vec![
                        (
                            self.t("Classic", "Классика"),
                            s.snow_style == SnowStyle::Classic,
                            Message::SnowStyleChanged(SnowStyle::Classic),
                        ),
                        (
                            self.t("Snowstorm", "Вьюга"),
                            s.snow_style == SnowStyle::Snowstorm,
                            Message::SnowStyleChanged(SnowStyle::Snowstorm),
                        ),
                        (
                            self.t("Minimal dots", "Точки"),
                            s.snow_style == SnowStyle::MinimalDots,
                            Message::SnowStyleChanged(SnowStyle::MinimalDots),
                        ),
                    ],
                    on,
                ),
                segmented(
                    vec![
                        (
                            self.t("Classic", "Классика"),
                            s.snow_shape == SnowShape::Classic,
                            Message::SnowShapeChanged(SnowShape::Classic),
                        ),
                        (
                            self.t("Organic", "Органика"),
                            s.snow_shape == SnowShape::Organic,
                            Message::SnowShapeChanged(SnowShape::Organic),
                        ),
                        (
                            self.t("Geometric", "Геометрия"),
                            s.snow_shape == SnowShape::Geometric,
                            Message::SnowShapeChanged(SnowShape::Geometric),
                        ),
                    ],
                    on && s.snow_style == SnowStyle::Classic,
                ),
                slider_row(
                    self.t("Intensity", "Интенсивность"),
                    format!(
                        "≈{} {}",
                        format_thousands(approx_particles),
                        self.t("particles", "частиц")
                    ),
                    format!("{:.2}×", s.intensity),
                    0.0..=2.0,
                    s.intensity,
                    0.02,
                    Message::IntensityChanged,
                    on,
                ),
                slider_row(
                    self.t("Size", "Размер"),
                    "",
                    format!("{:.1} px", s.flake_size_px),
                    1.5..=18.0,
                    s.flake_size_px,
                    0.2,
                    Message::FlakeSizeChanged,
                    on,
                ),
                slider_row(
                    self.t("Opacity", "Непрозрачность"),
                    "",
                    percent(s.opacity),
                    0.0..=1.0,
                    s.opacity,
                    0.02,
                    Message::OpacityChanged,
                    on,
                ),
                wide_slider(
                    self.t("Shape", "Форма"),
                    percent(s.style_mix),
                    slider_widget(0.0..=1.0, s.style_mix, 0.02, Message::StyleMixChanged, on)
                        .width(Length::Fill),
                    scale_hints(
                        self.t("Soft bokeh", "Мягкие пятна"),
                        self.t("Crystals", "Кристаллы"),
                    ),
                    on,
                ),
            ],
        ))
        .push(group(
            self.t("Wind", "Ветер"),
            vec![
                slider_row(
                    self.t("Strength", "Сила"),
                    "",
                    format!("{:.0} {}", s.wind_strength, self.t("px/s", "px/с")),
                    -150.0..=150.0,
                    s.wind_strength,
                    1.0,
                    Message::WindStrengthChanged,
                    on,
                ),
                self.toggle_row(
                    SwitchId::LiveWeather,
                    self.t("Live weather", "Живая погода"),
                    self.t("Rolling squalls and gusts.", "Плавные шквалы и порывы."),
                    s.live_weather,
                    Message::LiveWeatherToggled,
                    on,
                ),
                slider_row(
                    self.t("Gustiness", "Порывистость"),
                    "",
                    percent(s.gustiness),
                    0.0..=2.0,
                    s.gustiness,
                    0.05,
                    Message::GustinessChanged,
                    on,
                ),
                wide_slider(
                    self.t("Direction", "Направление"),
                    format!("{deg:.0}° · {}", wind_compass(deg, self.lang())),
                    slider_widget(
                        0.0..=180.0,
                        wind_slider_pos(deg),
                        1.0,
                        |p| Message::WindDirectionChanged(180.0 - p),
                        on,
                    )
                    .width(Length::Fill),
                    segmented(
                        vec![
                            (
                                self.t("Left", "Влево"),
                                near(180.0),
                                Message::WindDirectionChanged(180.0),
                            ),
                            (
                                self.t("Down-left", "Влево-вниз"),
                                near(135.0),
                                Message::WindDirectionChanged(135.0),
                            ),
                            (
                                self.t("Down", "Вниз"),
                                near(90.0),
                                Message::WindDirectionChanged(90.0),
                            ),
                            (
                                self.t("Down-right", "Вправо-вниз"),
                                near(45.0),
                                Message::WindDirectionChanged(45.0),
                            ),
                            (
                                self.t("Right", "Вправо"),
                                near(0.0),
                                Message::WindDirectionChanged(0.0),
                            ),
                        ],
                        on,
                    ),
                    on,
                ),
            ],
        ))
        .into()
    }
}
