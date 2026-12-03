//! Rain, condensation and liquid-glass tab.

use de_core::types::{CondensationZone, LiquidGlassMode, RainDropSurface};
use iced::widget::{column, text};
use iced::{Element, Length};

use crate::format::{percent, wind_compass};
use crate::state::{Message, SettingsApp, SwitchId, wind_slider_pos};
use crate::theme::{Kind, TEXT_SECONDARY};
use crate::widgets::{
    btn, control_row, group, label_block, segmented, slider_row, slider_widget, stacked,
    wide_slider,
};

impl SettingsApp {
    pub(crate) fn view_rain(&self) -> Element<'_, Message> {
        let r = &self.config.rain;
        let c = &self.config.condensation;
        let lg = &self.config.liquid_glass;
        let on = self.config.scene.has_rain();
        let droplets_on = on && r.glass_drops_enabled;
        let cond_on = c.enabled;
        let live_mode = lg.backdrop_mode == LiquidGlassMode::LiveScreen;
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
            self.t("Streaks", "Струи дождя"),
            vec![
                slider_row(
                    self.t("Intensity", "Интенсивность"),
                    self.t(
                        "How heavy the falling rain looks (window droplets are configured below).",
                        "Плотность падающих струй (капли на стекле настраиваются ниже).",
                    ),
                    format!("{:.2}×", r.intensity),
                    0.0..=2.5,
                    r.intensity,
                    0.05,
                    Message::RainIntensityChanged,
                    on,
                ),
                slider_row(
                    self.t("Drop size", "Размер капель"),
                    "",
                    format!("{:.2}×", r.drop_size),
                    0.5..=2.2,
                    r.drop_size,
                    0.05,
                    Message::RainDropSizeChanged,
                    on,
                ),
                slider_row(
                    self.t("Visibility", "Видимость"),
                    "",
                    percent(r.opacity),
                    0.0..=1.0,
                    r.opacity,
                    0.02,
                    Message::RainOpacityChanged,
                    on,
                ),
                slider_row(
                    self.t("Wind strength", "Сила ветра"),
                    self.t(
                        "Rain has its own wind, separate from snow.",
                        "У дождя свой ветер, отдельный от снежного.",
                    ),
                    format!("{:.0} {}", r.wind_strength, self.t("px/s", "px/с")),
                    0.0..=300.0,
                    r.wind_strength,
                    1.0,
                    Message::RainWindStrengthChanged,
                    on,
                ),
                slider_row(
                    self.t("Gustiness", "Порывистость"),
                    self.t(
                        "Squall waves that shift rain angle and speed.",
                        "Шквальные волны, меняющие наклон и скорость дождя.",
                    ),
                    percent(r.gustiness),
                    0.0..=1.5,
                    r.gustiness,
                    0.05,
                    Message::RainGustinessChanged,
                    on,
                ),
                wide_slider(
                    self.t("Direction", "Направление"),
                    format!("{deg:.0}° · {}", wind_compass(deg, self.lang())),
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
                            (
                                self.t("Left", "Влево"),
                                near(180.0),
                                Message::RainWindDirectionChanged(180.0),
                            ),
                            (
                                self.t("Down-left", "Влево-вниз"),
                                near(135.0),
                                Message::RainWindDirectionChanged(135.0),
                            ),
                            (
                                self.t("Down", "Вниз"),
                                near(90.0),
                                Message::RainWindDirectionChanged(90.0),
                            ),
                            (
                                self.t("Down-right", "Вправо-вниз"),
                                near(45.0),
                                Message::RainWindDirectionChanged(45.0),
                            ),
                            (
                                self.t("Right", "Вправо"),
                                near(0.0),
                                Message::RainWindDirectionChanged(0.0),
                            ),
                        ],
                        on,
                    ),
                    on,
                ),
                slider_row(
                    self.t("Rain mist", "Дождевая дымка"),
                    self.t(
                        "Soft wet haze in the air during a downpour.",
                        "Лёгкая влажная пелена в воздухе во время ливня.",
                    ),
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
            self.t("Glass droplets", "Капли на стекле"),
            vec![
                self.toggle_row(
                    SwitchId::RainGlassDrops,
                    self.t("Running droplets", "Стекающие капли"),
                    self.t(
                        "Water beads form, slide down, and merge into heavier drops.",
                        "Капли собираются, стекают вниз и сливаются друг с другом.",
                    ),
                    r.glass_drops_enabled,
                    Message::RainGlassDropsToggled,
                    on,
                ),
                stacked(
                    label_block(
                        self.t("Where droplets appear", "Где появляются капли"),
                        self.t(
                            "Choose whether drops collect on windows, the whole screen, or both.",
                            "Выберите, где капли собираются и стекают: на окнах, на всём экране или везде.",
                        ),
                        droplets_on,
                    ),
                    segmented(
                        vec![
                            (
                                self.t("Windows", "Окна"),
                                r.drop_surface == RainDropSurface::Windows,
                                Message::RainDropSurfaceChanged(RainDropSurface::Windows),
                            ),
                            (
                                self.t("Screen", "Экран"),
                                r.drop_surface == RainDropSurface::Screen,
                                Message::RainDropSurfaceChanged(RainDropSurface::Screen),
                            ),
                            (
                                self.t("Both", "Везде"),
                                r.drop_surface == RainDropSurface::Both,
                                Message::RainDropSurfaceChanged(RainDropSurface::Both),
                            ),
                        ],
                        droplets_on,
                    ),
                ),
                slider_row(
                    self.t("Droplet amount", "Количество капель"),
                    self.t(
                        "How densely water beads cover the glass.",
                        "Как плотно капли покрывают стекло.",
                    ),
                    format!("{:.2}×", r.glass_density),
                    0.0..=2.0,
                    r.glass_density,
                    0.05,
                    Message::RainGlassDensityChanged,
                    droplets_on,
                ),
                self.toggle_row(
                    SwitchId::RainCursorWiper,
                    self.t("Wipe droplets with cursor", "Стирать капли курсором"),
                    self.t(
                        "A quick mouse sweep brushes water beads off the glass.",
                        "Быстрое движение мыши сметает капли со стекла.",
                    ),
                    r.cursor_wiper_enabled,
                    Message::RainCursorWiperToggled,
                    droplets_on,
                ),
                self.toggle_row(
                    SwitchId::RainSplashes,
                    self.t("Splashes", "Брызги"),
                    self.t(
                        "Tiny splashes when rain hits window tops and the bottom of the screen.",
                        "Мелкие брызги при ударе дождя о края окон и низ экрана.",
                    ),
                    r.splashes_enabled,
                    Message::RainSplashesToggled,
                    on,
                ),
            ],
        ))
        .push(group(
            self.t("Condensation", "Запотевание стекла"),
            vec![
                self.toggle_row(
                    SwitchId::Condensation,
                    self.t("Fogged glass", "Эффект запотевания"),
                    self.t(
                        "Works in any weather mode. Move the cursor to wipe clear trails.",
                        "Работает в любом режиме погоды. Проведите мышью, чтобы протереть стекло.",
                    ),
                    c.enabled,
                    Message::CondensationToggled,
                    true,
                ),
                stacked(
                    label_block(
                        self.t("Area", "Область"),
                        self.t(
                            "Where condensation gathers on the screen.",
                            "Где именно появляется запотевание.",
                        ),
                        cond_on,
                    ),
                    segmented(
                        vec![
                            (
                                self.t("Edges", "Края"),
                                c.zone == CondensationZone::Edges,
                                Message::CondensationZoneChanged(CondensationZone::Edges),
                            ),
                            (
                                self.t("Windows", "Окна"),
                                c.zone == CondensationZone::Windows,
                                Message::CondensationZoneChanged(CondensationZone::Windows),
                            ),
                            (
                                self.t("Wallpaper", "Обои"),
                                c.zone == CondensationZone::WallpaperOnly,
                                Message::CondensationZoneChanged(CondensationZone::WallpaperOnly),
                            ),
                            (
                                self.t("Full screen", "Весь экран"),
                                c.zone == CondensationZone::Fullscreen,
                                Message::CondensationZoneChanged(CondensationZone::Fullscreen),
                            ),
                        ],
                        cond_on,
                    ),
                ),
                slider_row(
                    self.t("Density", "Плотность"),
                    "",
                    percent(c.density),
                    0.0..=1.0,
                    c.density,
                    0.02,
                    Message::CondensationDensityChanged,
                    cond_on,
                ),
                slider_row(
                    self.t("Fogging speed", "Скорость запотевания"),
                    "",
                    format!("{:.2}×", c.buildup_rate),
                    0.05..=2.0,
                    c.buildup_rate,
                    0.05,
                    Message::CondensationBuildupChanged,
                    cond_on,
                ),
                slider_row(
                    self.t("Refog speed", "Возврат тумана"),
                    self.t(
                        "How quickly wiped glass fogs over again.",
                        "Как быстро протёртые следы снова затягиваются.",
                    ),
                    percent(c.refog_rate),
                    0.0..=1.0,
                    c.refog_rate,
                    0.02,
                    Message::CondensationRefogChanged,
                    cond_on,
                ),
                slider_row(
                    self.t("Wipe radius", "Радиус протирания"),
                    "",
                    format!("{:.0} px", c.wipe_radius_px),
                    12.0..=90.0,
                    c.wipe_radius_px,
                    2.0,
                    Message::CondensationWipeRadiusChanged,
                    cond_on,
                ),
                self.toggle_row(
                    SwitchId::CondensationDrips,
                    self.t("Condensation drips", "Стекание влаги"),
                    self.t(
                        "Heavy moisture rolls down into running droplets.",
                        "Накопившаяся влага собирается в стекающие капли.",
                    ),
                    c.drips_enabled,
                    Message::CondensationDripsToggled,
                    cond_on,
                ),
                control_row(
                    self.t("Clear glass", "Очистить стекло"),
                    self.t(
                        "Instantly wipes all condensation from the screen.",
                        "Мгновенно убирает всё запотевание с экрана.",
                    ),
                    btn(
                        self.t("Wipe clear", "Протереть"),
                        Kind::Secondary,
                        (cond_on && self.daemon_connected).then_some(Message::ClearCondensation),
                    ),
                    cond_on && self.daemon_connected,
                ),
            ],
        ))
        .push(group(
            self.t("Glass optics (Liquid Glass)", "Оптика стекла (Liquid Glass)"),
            vec![
                column![
                    label_block(
                        self.t("Background behind glass", "Что видно сквозь стекло"),
                        self.t(
                            "Controls how droplets, condensation, and desktop ice refract the image behind them.",
                            "Определяет, что именно преломляют и размывают капли, запотевание и лёд на обоях.",
                        ),
                        true,
                    ),
                    segmented(
                        vec![
                            (
                                self.t("Simple", "Упрощённый"),
                                lg.backdrop_mode == LiquidGlassMode::Procedural,
                                Message::LiquidGlassModeChanged(LiquidGlassMode::Procedural),
                            ),
                            (
                                self.t("Wallpaper", "Обои"),
                                lg.backdrop_mode == LiquidGlassMode::Wallpaper,
                                Message::LiquidGlassModeChanged(LiquidGlassMode::Wallpaper),
                            ),
                            (
                                self.t("Live screen", "Живой экран"),
                                lg.backdrop_mode == LiquidGlassMode::LiveScreen,
                                Message::LiquidGlassModeChanged(LiquidGlassMode::LiveScreen),
                            ),
                        ],
                        true,
                    ),
                    text(self.liquid_glass_status_hint())
                        .size(12)
                        .color(TEXT_SECONDARY),
                ]
                .spacing(10)
                .into(),
                slider_row(
                    self.t("Refraction", "Преломление"),
                    self.t(
                        "How strongly water drops and ice bend the background.",
                        "Насколько сильно капли и лёд искажают фон за собой.",
                    ),
                    percent(lg.refraction_strength),
                    0.0..=1.5,
                    lg.refraction_strength,
                    0.05,
                    Message::LiquidGlassRefractionChanged,
                    true,
                ),
                slider_row(
                    self.t("Glass blur", "Матовость стекла"),
                    self.t(
                        "Blur strength of fogged and frosted glass.",
                        "Степень размытия запотевшего и обледеневшего стекла.",
                    ),
                    percent(lg.blur_strength),
                    0.0..=1.0,
                    lg.blur_strength,
                    0.02,
                    Message::LiquidGlassBlurChanged,
                    true,
                ),
                slider_row(
                    self.t("Prism shimmer", "Радужный блик"),
                    self.t(
                        "Subtle chromatic rainbow edge inside water droplets.",
                        "Тонкая цветная кайма по краям капель (дисперсия).",
                    ),
                    percent(lg.dispersion),
                    0.0..=1.0,
                    lg.dispersion,
                    0.02,
                    Message::LiquidGlassDispersionChanged,
                    true,
                ),
                slider_row(
                    self.t("Light highlights", "Световые блики"),
                    self.t(
                        "Bright focused glints cast through droplets (caustics).",
                        "Яркие солнечные блики сквозь капли воды (каустика).",
                    ),
                    percent(lg.caustic_intensity),
                    0.0..=1.0,
                    lg.caustic_intensity,
                    0.02,
                    Message::LiquidGlassCausticsChanged,
                    true,
                ),
                stacked(
                    label_block(
                        self.t("Live capture rate", "Частота обновления фона"),
                        self.t(
                            "Used only in Live screen mode. Lower values use less GPU.",
                            "Работает только в режиме «Живой экран». Ниже — меньше нагрузка.",
                        ),
                        live_mode,
                    ),
                    segmented(
                        vec![
                            (
                                "15 FPS",
                                lg.live_capture_fps == 15,
                                Message::LiquidGlassCaptureFpsChanged(15),
                            ),
                            (
                                "20 FPS",
                                lg.live_capture_fps == 20,
                                Message::LiquidGlassCaptureFpsChanged(20),
                            ),
                            (
                                "30 FPS",
                                lg.live_capture_fps == 30,
                                Message::LiquidGlassCaptureFpsChanged(30),
                            ),
                        ],
                        live_mode,
                    ),
                ),
            ],
        ))
        .into()
    }
}
