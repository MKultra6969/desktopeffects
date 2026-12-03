//! Top-level view: sidebar, save bar and the tab switch.

use de_core::types::{Language, SceneMode};
use iced::widget::{
    button, column, container, float, mouse_area, row, scrollable, space, stack, text,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Vector, mouse};

use crate::icons::{Icon, icon};
use crate::state::{Message, SettingsApp, Tab, section_index};
use crate::theme::{
    ACCENT_BRIGHT, BAR_CLEARANCE, BAR_SLIDE, BG_FLOATING_BAR, BG_SIDEBAR, BG_WINDOW, BORDER_STRONG,
    BORDER_SUBTLE, CARD_RADIUS, CONTENT_MAX_WIDTH, Kind, SEMIBOLD, SIDEBAR_WIDTH, STATUS_ACTIVE,
    STATUS_WARN, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, card_style, faded_button, fill_style,
    styled_scrollable,
};
use crate::widgets::{
    btn, compact_btn, icon_btn, label_block, nav_item, segmented, soft_shadow, status_dot,
};

impl SettingsApp {
    pub(crate) fn view(&self) -> Element<'_, Message> {
        let (title, subtitle) = match self.tab {
            Tab::General => (
                self.t("Overview", "Обзор"),
                self.t(
                    "Weather mode, graphics quality, startup, and updates.",
                    "Погода на экране, качество графики, запуск и обновления.",
                ),
            ),
            Tab::SnowPhysics => (
                self.t("Snowfall", "Снегопад"),
                self.t(
                    "Snowflake look, density, and wind direction.",
                    "Вид снежинок, плотность и направление ветра.",
                ),
            ),
            Tab::DriftsAndInput => (
                self.t("Drifts & cursor", "Сугробы и курсор"),
                self.t(
                    "Snow buildup on windows, snowballs, and pointer interaction.",
                    "Накопление снега на окнах, снежки и реакция на мышь.",
                ),
            ),
            Tab::Rain => (
                self.t("Rain & glass", "Дождь и стекло"),
                self.t(
                    "Rain streaks, window droplets, glass fogging, and optics.",
                    "Струи дождя, капли, запотевание и оптика стекла.",
                ),
            ),
            Tab::Atmosphere => (
                self.t("Atmosphere", "Атмосфера"),
                self.t(
                    "Icicles, frost, desktop ice, blizzard haze, and lighting.",
                    "Сосульки, иней, лёд на обоях, вьюга и освещение.",
                ),
            ),
            Tab::Effects => (
                self.t("Effects", "Эффекты"),
                self.t(
                    "Festive garland, click bursts, and sound effects.",
                    "Праздничная гирлянда, вспышки по клику и звуки.",
                ),
            ),
            Tab::Performance => (
                self.t("Performance", "Производительность"),
                self.t(
                    "Frame rate, fullscreen app rules, battery saver, and monitors.",
                    "Плавность, пауза в играх и приложениях, батарея и мониторы.",
                ),
            ),
        };

        let mut header = row![
            column![
                text(title).size(22).font(SEMIBOLD).color(TEXT_PRIMARY),
                text(subtitle).size(13).color(TEXT_SECONDARY),
            ]
            .spacing(4)
            .width(Length::Fill),
        ]
        .spacing(16)
        .align_y(Alignment::Center);
        if let Some(i) = section_index(self.tab) {
            header = header.push(icon_btn(
                Icon::Reset,
                self.t("Reset section", "Сбросить раздел"),
                Kind::Ghost,
                self.derived.section_dirty[i].then_some(Message::ResetSection),
            ));
        }

        let body = match self.tab {
            Tab::General => self.view_general(),
            Tab::SnowPhysics => self.view_snow_physics(),
            Tab::DriftsAndInput => self.view_drifts_and_input(),
            Tab::Rain => self.view_rain(),
            Tab::Atmosphere => self.view_atmosphere(),
            Tab::Effects => self.view_effects(),
            Tab::Performance => self.view_performance(),
        };

        let page = container(
            column![header, body]
                .spacing(24)
                .max_width(CONTENT_MAX_WIDTH),
        )
        .center_x(Length::Fill)
        .padding(Padding {
            top: 28.0,
            right: 24.0,
            bottom: BAR_CLEARANCE,
            left: 24.0,
        });

        // The bar floats above the content (stack layer), so showing it never moves the page.
        let mut workspace = stack![
            scrollable(page)
                .style(styled_scrollable)
                .height(Length::Fill)
        ];
        let openness: f32 = self.bar.interpolate(0.0, 1.0, self.now);
        if openness > 0.0 {
            workspace = workspace.push(
                container(
                    // Idle interaction keeps clicks on the bar from reaching the page below.
                    // Slide is a draw-time translation, so the layout stays fixed while it moves.
                    float(
                        mouse_area(self.unsaved_bar(openness))
                            .interaction(mouse::Interaction::Idle),
                    )
                    .translate(move |_, _| {
                        Vector::new(0.0, (BAR_SLIDE * (1.0 - openness)).round())
                    }),
                )
                .center_x(Length::Fill)
                .align_bottom(Length::Fill)
                .padding(Padding {
                    top: 0.0,
                    right: 24.0,
                    bottom: 16.0,
                    left: 24.0,
                }),
            );
        }

        container(
            row![
                container(self.view_sidebar()).padding(Padding {
                    top: 8.0,
                    right: 0.0,
                    bottom: 8.0,
                    left: 8.0,
                }),
                workspace.width(Length::Fill),
            ]
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(BG_WINDOW)),
            text_color: Some(TEXT_PRIMARY),
            ..Default::default()
        })
        .into()
    }

    pub(crate) fn unsaved_bar(&self, alpha: f32) -> Element<'_, Message> {
        let fade = move |c: Color| Color {
            a: c.a * alpha,
            ..c
        };
        let content = if self.saved_at.is_some() {
            row![
                icon(Icon::Check, fade(ACCENT_BRIGHT)),
                text(self.t("Saved", "Сохранено"))
                    .size(13)
                    .color(fade(TEXT_PRIMARY)),
            ]
            .spacing(8)
            .height(30)
            .align_y(Alignment::Center)
        } else {
            let question = if self.close_armed {
                self.t("Close without saving?", "Закрыть без сохранения?")
            } else {
                self.t("Unsaved changes", "Есть несохранённые изменения")
            };
            let (message, color) = if self.status_banner.is_empty() {
                (question.to_string(), TEXT_PRIMARY)
            } else {
                (self.status_banner.clone(), STATUS_WARN)
            };
            let bar_row = row![
                status_dot(fade(ACCENT_BRIGHT)),
                text(message)
                    .size(13)
                    .color(fade(color))
                    .width(Length::Fill),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            if self.close_armed {
                bar_row
                    .push(
                        button(text(self.t("Save and close", "Сохранить и закрыть")).size(13))
                            .on_press(Message::SaveAndClose)
                            .padding([7, 14])
                            .style(faded_button(Kind::Primary, alpha)),
                    )
                    .push(
                        button(
                            text(self.t("Close without saving", "Закрыть без сохранения")).size(13),
                        )
                        .on_press(Message::CloseWithoutSaving)
                        .padding([7, 14])
                        .style(faded_button(Kind::Ghost, alpha)),
                    )
                    .push(
                        button(icon(Icon::Close, fade(TEXT_SECONDARY)))
                            .on_press(Message::CancelClose)
                            .padding(6)
                            .style(faded_button(Kind::Ghost, alpha)),
                    )
            } else {
                bar_row
                    .push(
                        button(text(self.t("Discard", "Сбросить")).size(13))
                            .on_press(Message::DiscardChanges)
                            .padding([7, 14])
                            .style(faded_button(Kind::Ghost, alpha)),
                    )
                    .push(
                        button(text(self.t("Save", "Сохранить")).size(13))
                            .on_press(Message::SaveConfig)
                            .padding([7, 14])
                            .style(faded_button(Kind::Primary, alpha)),
                    )
                    .push(
                        button(icon(Icon::Close, fade(TEXT_SECONDARY)))
                            .on_press(Message::DismissBar)
                            .padding(6)
                            .style(faded_button(Kind::Ghost, alpha)),
                    )
            }
        };
        let bar = container(content)
            .padding([10, 14])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(fade(BG_FLOATING_BAR))),
                border: Border {
                    color: fade(BORDER_STRONG),
                    width: 1.0,
                    radius: CARD_RADIUS.into(),
                },
                text_color: Some(fade(TEXT_PRIMARY)),
                ..Default::default()
            });
        soft_shadow(bar, alpha)
    }

    pub(crate) fn view_sidebar(&self) -> Element<'_, Message> {
        let online = self.daemon_connected;
        let (status_label, dot) = if !online {
            (
                self.t("Not running", "Не запущено").to_string(),
                TEXT_MUTED,
            )
        } else if self.status.paused {
            (self.t("Paused", "На паузе").to_string(), STATUS_WARN)
        } else {
            (
                format!(
                    "{} · {:.0} FPS",
                    self.t("Running", "Работает"),
                    self.status.average_fps
                ),
                STATUS_ACTIVE,
            )
        };

        let status = container(
            row![
                status_dot(dot),
                text(status_label).size(13).color(TEXT_SECONDARY),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([4, 10]);

        let update_badge = self.has_available_update() && self.tab != Tab::General;
        let nav = column![
            nav_item(
                Icon::Overview,
                self.t("Overview", "Обзор"),
                Tab::General,
                self.tab,
                update_badge,
            ),
            nav_item(
                Icon::Snow,
                self.t("Snowfall", "Снегопад"),
                Tab::SnowPhysics,
                self.tab,
                false,
            ),
            nav_item(
                Icon::Cursor,
                self.t("Drifts & cursor", "Сугробы и курсор"),
                Tab::DriftsAndInput,
                self.tab,
                false,
            ),
            nav_item(
                Icon::Rain,
                self.t("Rain & glass", "Дождь и стекло"),
                Tab::Rain,
                self.tab,
                false,
            ),
            nav_item(
                Icon::Atmosphere,
                self.t("Atmosphere", "Атмосфера"),
                Tab::Atmosphere,
                self.tab,
                false,
            ),
            nav_item(
                Icon::Effects,
                self.t("Effects", "Эффекты"),
                Tab::Effects,
                self.tab,
                false,
            ),
            nav_item(
                Icon::Performance,
                self.t("Performance", "Производительность"),
                Tab::Performance,
                self.tab,
                false,
            ),
        ]
        .spacing(2);

        let language = segmented(
            vec![
                (
                    "ENG",
                    self.lang() == Language::Eng,
                    Message::LanguageSelected(Language::Eng),
                ),
                (
                    "RUS",
                    self.lang() == Language::Rus,
                    Message::LanguageSelected(Language::Rus),
                ),
            ],
            true,
        );

        let controls = row![
            compact_btn(
                if self.status.paused {
                    Icon::Play
                } else {
                    Icon::Pause
                },
                if self.status.paused {
                    self.t("Resume", "Пуск")
                } else {
                    self.t("Pause", "Пауза")
                },
                online.then_some(Message::TogglePaused),
            ),
            compact_btn(
                Icon::Wind,
                self.t("Gust", "Порыв"),
                online.then_some(Message::BlowAway),
            ),
        ]
        .spacing(6);

        container(
            column![status, nav, space::vertical(), language, controls]
                .spacing(16)
                .padding(10),
        )
        .width(Length::Fixed(SIDEBAR_WIDTH))
        .height(Length::Fill)
        .style(fill_style(BG_SIDEBAR, BORDER_SUBTLE, 12.0))
        .into()
    }
}

impl SettingsApp {
    /// Banner shown on tabs whose effect is not part of the current scene.
    pub(crate) fn scene_off_banner(&self, snow: bool) -> Element<'_, Message> {
        let (title, hint_text, enable, together) = if snow {
            (
                self.t("Snow is currently off", "Снег сейчас выключен"),
                self.t(
                    "Turn on snow or mix mode to see these settings in action.",
                    "Включите снег или смешанный режим, чтобы увидеть эти настройки.",
                ),
                Message::SceneSelected(SceneMode::Snow),
                self.t("Mix with rain", "Вместе с дождём"),
            )
        } else {
            (
                self.t("Rain is currently off", "Дождь сейчас выключен"),
                self.t(
                    "Rain settings below apply once enabled. Condensation and glass optics always work.",
                    "Настройки дождя ниже заработают после включения. Запотевание и оптика стекла работают всегда.",
                ),
                Message::SceneSelected(SceneMode::Rain),
                self.t("Mix with snow", "Вместе со снегом"),
            )
        };
        container(
            row![
                label_block(title, hint_text, true),
                btn(self.t("Enable", "Включить"), Kind::Primary, Some(enable)),
                btn(together, Kind::Secondary, Some(Message::MixToggled(true))),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([12, 16])
        .style(card_style)
        .width(Length::Fill)
        .into()
    }
}
