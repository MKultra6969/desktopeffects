//! Snow physics tab.

use iced::widget::column;
use iced::{Element, Length};

use crate::format::{format_thousands, percent, wind_compass};
use crate::state::{Message, SettingsApp, wind_slider_pos};
use crate::widgets::{segmented, group, scale_hints, slider_widget, slider_row, wide_slider};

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
            "Снежинки",
            vec![
                slider_row(
                    "Интенсивность",
                    format!("≈{} частиц", format_thousands(approx_particles)),
                    format!("{:.2}×", s.intensity),
                    0.0..=2.0,
                    s.intensity,
                    0.02,
                    Message::IntensityChanged,
                    on,
                ),
                slider_row(
                    "Размер",
                    "",
                    format!("{:.1} px", s.flake_size_px),
                    1.5..=18.0,
                    s.flake_size_px,
                    0.2,
                    Message::FlakeSizeChanged,
                    on,
                ),
                slider_row(
                    "Непрозрачность",
                    "",
                    percent(s.opacity),
                    0.0..=1.0,
                    s.opacity,
                    0.02,
                    Message::OpacityChanged,
                    on,
                ),
                wide_slider(
                    "Форма",
                    percent(s.style_mix),
                    slider_widget(0.0..=1.0, s.style_mix, 0.02, Message::StyleMixChanged, on)
                        .width(Length::Fill),
                    scale_hints("Мягкие пятна", "Кристаллы"),
                    on,
                ),
            ],
        ))
        .push(group(
            "Ветер",
            vec![
                slider_row(
                    "Сила",
                    "",
                    format!("{:.0} px/с", s.wind_strength),
                    -150.0..=150.0,
                    s.wind_strength,
                    1.0,
                    Message::WindStrengthChanged,
                    on,
                ),
                slider_row(
                    "Порывистость",
                    "",
                    percent(s.gustiness),
                    0.0..=2.0,
                    s.gustiness,
                    0.05,
                    Message::GustinessChanged,
                    on,
                ),
                wide_slider(
                    "Направление",
                    format!("{deg:.0}° · {}", wind_compass(deg)),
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
                            ("Влево", near(180.0), Message::WindDirectionChanged(180.0)),
                            ("Влево-вниз", near(135.0), Message::WindDirectionChanged(135.0)),
                            ("Вниз", near(90.0), Message::WindDirectionChanged(90.0)),
                            ("Вправо-вниз", near(45.0), Message::WindDirectionChanged(45.0)),
                            ("Вправо", near(0.0), Message::WindDirectionChanged(0.0)),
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
