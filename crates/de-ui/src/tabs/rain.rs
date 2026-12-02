//! Rain and liquid-glass tab.

use iced::Element;
use iced::widget::column;
use iced::Length;

use crate::format::{percent, wind_compass};
use crate::state::{Message, SettingsApp, SwitchId, wind_slider_pos};
use crate::widgets::{group, segmented, slider_row, slider_widget, wide_slider};

impl SettingsApp {
    pub(crate) fn view_rain(&self) -> Element<'_, Message> {
        let r = &self.config.rain;
        let on = self.config.scene.has_rain();
        let deg = r.wind_direction_deg;
        let near = |target: f32| {
            let d = (deg - target).rem_euclid(360.0);
            d.min(360.0 - d) < 22.5
        };

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(false));
        }
        page.push(group(
            "Струи",
            vec![
                slider_row(
                    "Интенсивность",
                    "Только плотность падающих струй.",
                    format!("{:.2}×", r.intensity),
                    0.0..=2.5,
                    r.intensity,
                    0.05,
                    Message::RainIntensityChanged,
                    on,
                ),
                slider_row(
                    "Размер капель",
                    "",
                    format!("{:.2}×", r.drop_size),
                    0.5..=2.2,
                    r.drop_size,
                    0.05,
                    Message::RainDropSizeChanged,
                    on,
                ),
                slider_row(
                    "Непрозрачность",
                    "",
                    percent(r.opacity),
                    0.0..=1.0,
                    r.opacity,
                    0.02,
                    Message::RainOpacityChanged,
                    on,
                ),
                slider_row(
                    "Сила ветра",
                    "Собственный ветер дождя, не снежный.",
                    format!("{:.0} px/с", r.wind_strength),
                    0.0..=300.0,
                    r.wind_strength,
                    1.0,
                    Message::RainWindStrengthChanged,
                    on,
                ),
                wide_slider(
                    "Направление",
                    format!("{deg:.0}° · {}", wind_compass(deg)),
                    slider_widget(
                        0.0..=180.0,
                        wind_slider_pos(deg),
                        1.0,
                        |p| Message::RainWindDirectionChanged(180.0 - p),
                        on,
                    )
                    .width(Length::Fill),
                    segmented(
                        vec![
                            ("Влево", near(180.0), Message::RainWindDirectionChanged(180.0)),
                            ("Влево-вниз", near(135.0), Message::RainWindDirectionChanged(135.0)),
                            ("Вниз", near(90.0), Message::RainWindDirectionChanged(90.0)),
                            ("Вправо-вниз", near(45.0), Message::RainWindDirectionChanged(45.0)),
                            ("Вправо", near(0.0), Message::RainWindDirectionChanged(0.0)),
                        ],
                        on,
                    ),
                    on,
                ),
                slider_row(
                    "Дымка",
                    "Влажная пелена от ливня.",
                    percent(r.mist_intensity),
                    0.0..=1.0,
                    r.mist_intensity,
                    0.02,
                    Message::RainMistChanged,
                    on,
                ),
            ],
        ))
        .push(group(
            "Капли на окнах",
            vec![
                slider_row(
                    "Мокрое стекло",
                    "Частота и количество капель на окнах.",
                    format!("{:.2}×", r.glass_density),
                    0.0..=2.0,
                    r.glass_density,
                    0.05,
                    Message::RainGlassDensityChanged,
                    on && r.glass_drops_enabled,
                ),
                self.toggle_row(
                    SwitchId::RainGlassDrops,
                    "Стекающие капли",
                    "Капли бегут по окнам и сливаются друг с другом.",
                    r.glass_drops_enabled,
                    Message::RainGlassDropsToggled,
                    on,
                ),
                self.toggle_row(
                    SwitchId::RainSplashes,
                    "Брызги",
                    "Капли отскакивают от краёв окон и низа экрана.",
                    r.splashes_enabled,
                    Message::RainSplashesToggled,
                    on,
                ),
                self.toggle_row(
                    SwitchId::RainCursorWiper,
                    "Курсор стирает капли",
                    "Быстрое движение мыши сметает капли.",
                    r.cursor_wiper_enabled,
                    Message::RainCursorWiperToggled,
                    on,
                ),
            ],
        ))
        .into()
    }
}
