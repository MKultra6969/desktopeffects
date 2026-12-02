//! Rain and liquid-glass tab.

use iced::Element;
use iced::widget::column;

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::widgets::{group, slider_row};

impl SettingsApp {
    pub(crate) fn view_rain(&self) -> Element<'_, Message> {
        let r = &self.config.rain;
        let on = self.config.scene.has_rain();

        let mut page = column![].spacing(24);
        if !on {
            page = page.push(self.scene_off_banner(false));
        }
        page.push(group(
            "Струи",
            vec![
                slider_row(
                    "Интенсивность",
                    "",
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
                    "Снос ветром",
                    "",
                    format!("{:.1}×", r.wind_sensitivity),
                    0.0..=5.0,
                    r.wind_sensitivity,
                    0.1,
                    Message::RainWindSensitivityChanged,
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
