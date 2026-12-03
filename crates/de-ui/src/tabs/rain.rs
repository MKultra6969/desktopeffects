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
            self.t("Streaks", "Струи"),
            vec![
                slider_row(
                    self.t("Intensity", "Интенсивность"),
                    self.t("Falling-streak density only.", "Только плотность падающих струй."),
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
                    self.t("Opacity", "Непрозрачность"),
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
                        "Rain's own wind, independent of snow.",
                        "Собственный ветер дождя, не снежный.",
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
                        "Squall waves modulating rain angle and speed.",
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
                    self.t("Mist", "Дымка"),
                    self.t("Wet haze from the downpour.", "Влажная пелена от ливня."),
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
                        "Droplets gather, run down and merge.",
                        "Капли собираются, стекают и сливаются друг с другом.",
                    ),
                    r.glass_drops_enabled,
                    Message::RainGlassDropsToggled,
                    on,
                ),
                stacked(
                    label_block(
                        self.t("Surface", "Поверхность"),
                        self.t(
                            "Where glass droplets accumulate and slide.",
                            "Где собираются и стекают капли на стекле.",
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
                    self.t("Wet glass", "Мокрое стекло"),
                    self.t(
                        "Droplet spawn rate and count.",
                        "Частота и количество капель на стекле.",
                    ),
                    format!("{:.2}×", r.glass_density),
                    0.0..=2.0,
                    r.glass_density,
                    0.05,
                    Message::RainGlassDensityChanged,
                    droplets_on,
                ),
                self.toggle_row(
                    SwitchId::RainSplashes,
                    self.t("Splashes", "Брызги"),
                    self.t(
                        "Droplets bounce off window edges and the bottom of the screen.",
                        "Капли отскакивают от краёв окон и низа экрана.",
                    ),
                    r.splashes_enabled,
                    Message::RainSplashesToggled,
                    on,
                ),
                self.toggle_row(
                    SwitchId::RainCursorWiper,
                    self.t("Cursor wipes droplets", "Курсор стирает капли"),
                    self.t(
                        "A fast pointer sweep wipes droplets away.",
                        "Быстрое движение мыши сметает капли.",
                    ),
                    r.cursor_wiper_enabled,
                    Message::RainCursorWiperToggled,
                    on,
                ),
            ],
        ))
        .push(group(
            self.t("Condensation", "Запотевание"),
            vec![
                self.toggle_row(
                    SwitchId::Condensation,
                    self.t("Glass fogging", "Запотевание стекла"),
                    self.t(
                        "Works both with rain and independently. Wipe trails with the cursor.",
                        "Работает как с дождём, так и отдельно. Протирается курсором.",
                    ),
                    c.enabled,
                    Message::CondensationToggled,
                    true,
                ),
                stacked(
                    label_block(self.t("Zone", "Зона"), "", cond_on),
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
                                self.t("Fullscreen", "Весь экран"),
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
                    self.t("Buildup speed", "Скорость запотевания"),
                    "",
                    format!("{:.2}×", c.buildup_rate),
                    0.05..=2.0,
                    c.buildup_rate,
                    0.05,
                    Message::CondensationBuildupChanged,
                    cond_on,
                ),
                slider_row(
                    self.t("Refog rate", "Восстановление тумана"),
                    self.t(
                        "How quickly wiped glass fogs over again.",
                        "Как быстро протёртое стекло снова затягивается туманом.",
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
                    self.t("Condensation drips", "Капли конденсата"),
                    self.t(
                        "Dense moisture rolls down into running droplets.",
                        "Накопившаяся влага стекает каплями вниз.",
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
                        self.t("Wipe clear", "Протереть стекло"),
                        Kind::Secondary,
                        cond_on.then_some(Message::ClearCondensation),
                    ),
                    cond_on,
                ),
            ],
        ))
        .push(group(
            "Liquid Glass",
            vec![
                column![
                    label_block(
                        self.t("Backdrop", "Подложка"),
                        self.t(
                            "Optical source for droplet refraction, condensation and desktop ice.",
                            "Источник для преломления капель, запотевания и льда на обоях.",
                        ),
                        true,
                    ),
                    segmented(
                        vec![
                            (
                                self.t("Procedural", "Процедурный"),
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
                    "",
                    percent(lg.refraction_strength),
                    0.0..=1.5,
                    lg.refraction_strength,
                    0.05,
                    Message::LiquidGlassRefractionChanged,
                    true,
                ),
                slider_row(
                    self.t("Glass blur", "Размытие стекла"),
                    "",
                    percent(lg.blur_strength),
                    0.0..=1.0,
                    lg.blur_strength,
                    0.02,
                    Message::LiquidGlassBlurChanged,
                    true,
                ),
                slider_row(
                    self.t("Dispersion", "Дисперсия"),
                    self.t(
                        "Subtle chromatic prism edge inside droplets.",
                        "Тонкая призматическая кайма внутри капель.",
                    ),
                    percent(lg.dispersion),
                    0.0..=1.0,
                    lg.dispersion,
                    0.02,
                    Message::LiquidGlassDispersionChanged,
                    true,
                ),
                slider_row(
                    self.t("Caustics", "Каустика"),
                    self.t(
                        "Focused bright spot inside droplet shadows.",
                        "Сфокусированный световой блик в тени капель.",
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
                        self.t("Live capture rate", "Частота захвата"),
                        self.t(
                            "Used only in Live screen mode.",
                            "Используется только в режиме «Живой экран».",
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
