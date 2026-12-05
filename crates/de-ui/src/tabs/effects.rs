//! Garland, click effects, and sound tab.

use std::fmt;

use de_core::types::{ClickEffectStyle, GarlandMode, GarlandPalette};
use iced::widget::{column, pick_list};
use iced::{Element, Length};

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::theme::{pick_list_style, styled_menu};
use crate::widgets::{control_row, group, hint_enabled, label_block, segmented, slider_row, stacked};

#[derive(Clone, PartialEq, Eq)]
struct AudioDeviceChoice {
    device: Option<String>,
    label: String,
}

impl fmt::Display for AudioDeviceChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

impl SettingsApp {
    pub(crate) fn view_effects(&self) -> Element<'_, Message> {
        let garland = &self.config.garland;
        let click = &self.config.click_effects;
        let audio = &self.config.audio;
        let audio_enabled = audio.enabled;

        let mut audio_choices = vec![AudioDeviceChoice {
            device: None,
            label: self
                .t("System default", "Системное по умолчанию")
                .to_string(),
        }];
        for name in &self.audio_devices {
            audio_choices.push(AudioDeviceChoice {
                device: Some(name.clone()),
                label: name.clone(),
            });
        }
        if let Some(current) = &audio.device
            && !audio_choices
                .iter()
                .any(|choice| choice.device.as_ref() == Some(current))
        {
            audio_choices.push(AudioDeviceChoice {
                device: Some(current.clone()),
                label: current.clone(),
            });
        }
        let selected_audio = audio_choices
            .iter()
            .find(|choice| choice.device == audio.device)
            .cloned();

        column![
            group(
                self.t("Garland", "Гирлянда"),
                vec![
                    self.toggle_row(
                        SwitchId::Garland,
                        self.t("Festive garland", "Праздничная гирлянда"),
                        self.t(
                            "A string of glowing bulbs along the top edge that sways in the wind.",
                            "Провод с огоньками сверху экрана, который мягко качается на ветру.",
                        ),
                        garland.enabled,
                        Message::GarlandToggled,
                        true,
                    ),
                    stacked(
                        label_block(
                            self.t("Bulb colors", "Цвета лампочек"),
                            "",
                            garland.enabled,
                        ),
                        segmented(
                            vec![
                                (
                                    self.t("Classic", "Классика"),
                                    garland.palette == GarlandPalette::Classic,
                                    Message::GarlandPaletteChanged(GarlandPalette::Classic),
                                ),
                                (
                                    self.t("Warm white", "Тёплый белый"),
                                    garland.palette == GarlandPalette::WarmWhite,
                                    Message::GarlandPaletteChanged(GarlandPalette::WarmWhite),
                                ),
                                (
                                    self.t("Winter ice", "Зимний лёд"),
                                    garland.palette == GarlandPalette::WinterIce,
                                    Message::GarlandPaletteChanged(GarlandPalette::WinterIce),
                                ),
                            ],
                            garland.enabled,
                        ),
                    ),
                    stacked(
                        label_block(
                            self.t("Light animation", "Режим свечения"),
                            "",
                            garland.enabled,
                        ),
                        segmented(
                            vec![
                                (
                                    self.t("Twinkle", "Мерцание"),
                                    garland.mode == GarlandMode::Twinkle,
                                    Message::GarlandModeChanged(GarlandMode::Twinkle),
                                ),
                                (
                                    self.t("Wave", "Волна"),
                                    garland.mode == GarlandMode::Wave,
                                    Message::GarlandModeChanged(GarlandMode::Wave),
                                ),
                                (
                                    self.t("Chase", "Бегущий огонь"),
                                    garland.mode == GarlandMode::Chase,
                                    Message::GarlandModeChanged(GarlandMode::Chase),
                                ),
                                (
                                    self.t("Steady", "Ровный"),
                                    garland.mode == GarlandMode::Steady,
                                    Message::GarlandModeChanged(GarlandMode::Steady),
                                ),
                            ],
                            garland.enabled,
                        ),
                    ),
                    self.toggle_row(
                        SwitchId::GarlandSnow,
                        self.t("Snow on wire", "Снег на проводе"),
                        self.t(
                            "Snow settles on the wire and shakes loose when it sways.",
                            "Снег ложится на провод и осыпается при качании.",
                        ),
                        garland.snow_on_wire,
                        Message::GarlandSnowToggled,
                        garland.enabled,
                    ),
                    slider_row(
                        self.t("Brightness & opacity", "Яркость и видимость"),
                        "",
                        percent(garland.opacity),
                        0.0..=1.0,
                        garland.opacity,
                        0.02,
                        Message::GarlandOpacityChanged,
                        garland.enabled,
                    ),
                ],
            ),
            group(
                self.t("Click effects", "Эффекты по клику"),
                vec![
                    stacked(
                        self.toggle_row(
                            SwitchId::ClickEffects,
                            self.t("Bursts on click", "Вспышки при клике"),
                            self.t(
                                "Sparks or snowflakes burst from the cursor with a gentle air puff.",
                                "Фейерверк или снежинки разлетаются от курсора с лёгким порывом ветра.",
                            ),
                            click.enabled,
                            Message::ClickEffectsToggled,
                            true,
                        ),
                        hint_enabled(
                            self.t(
                                "Works on left click in X11, Windows, and macOS (requires Accessibility permission on macOS). On KDE Wayland press Meta+Shift+F; on GNOME use the top bar menu.",
                                "Срабатывает по ЛКМ в X11, Windows и macOS (на macOS требуется разрешение «Универсальный доступ»). В KDE Wayland — Meta+Shift+F; в GNOME — через меню на панели.",
                            ),
                            click.enabled,
                        ),
                    ),
                    stacked(
                        label_block(
                            self.t("Burst style", "Тип вспышки"),
                            "",
                            click.enabled,
                        ),
                        segmented(
                            vec![
                                (
                                    self.t("Fireworks", "Фейерверк"),
                                    click.style == ClickEffectStyle::Fireworks,
                                    Message::ClickStyleChanged(ClickEffectStyle::Fireworks),
                                ),
                                (
                                    self.t("Snowflakes", "Снежинки"),
                                    click.style == ClickEffectStyle::Snowflakes,
                                    Message::ClickStyleChanged(ClickEffectStyle::Snowflakes),
                                ),
                                (
                                    self.t("Mixed", "Смешанный"),
                                    click.style == ClickEffectStyle::Mixed,
                                    Message::ClickStyleChanged(ClickEffectStyle::Mixed),
                                ),
                            ],
                            click.enabled,
                        ),
                    ),
                    slider_row(
                        self.t("Size", "Размер"),
                        "",
                        format!("{:.2}×", click.scale),
                        0.4..=2.0,
                        click.scale,
                        0.05,
                        Message::ClickScaleChanged,
                        click.enabled,
                    ),
                ],
            ),
            group(
                self.t("Sound effects", "Звуковые эффекты"),
                vec![
                    self.toggle_row(
                        SwitchId::Audio,
                        self.t("Sound", "Звуки эффектов"),
                        self.t(
                            "Subtle icicle snaps, snow puffs, brushing, and fireworks.",
                            "Тихие щелчки сосулек, шорох снега, броски снежков и фейерверки.",
                        ),
                        audio_enabled,
                        Message::AudioToggled,
                        true,
                    ),
                    slider_row(
                        self.t("Volume", "Громкость"),
                        "",
                        percent(audio.volume),
                        0.0..=1.0,
                        audio.volume,
                        0.01,
                        Message::AudioVolumeChanged,
                        audio_enabled,
                    ),
                    control_row(
                        self.t("Output device", "Устройство вывода"),
                        self.t(
                            "System default follows your desktop's active speakers or headphones.",
                            "«Системное по умолчанию» использует выбранные в ОС колонки или наушники.",
                        ),
                        pick_list(audio_choices, selected_audio, move |choice| {
                            if audio_enabled {
                                Message::AudioDeviceSelected(choice.device)
                            } else {
                                Message::Noop
                            }
                        })
                        .style(pick_list_style(audio_enabled))
                        .menu_style(styled_menu)
                        .text_size(13)
                        .padding([6, 12])
                        .width(Length::Fixed(240.0)),
                        audio_enabled,
                    ),
                ],
            ),
        ]
        .spacing(24)
        .into()
    }
}
