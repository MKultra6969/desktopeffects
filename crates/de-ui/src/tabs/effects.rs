//! Garland, click effects, and sound tab.

use std::fmt;

use de_core::types::{ClickEffectStyle, GarlandMode, GarlandPalette};
use iced::widget::{column, pick_list};
use iced::{Element, Length};

use crate::format::percent;
use crate::state::{Message, SettingsApp, SwitchId};
use crate::theme::{pick_list_style, styled_menu};
use crate::widgets::{control_row, group, hint, segmented, slider_row};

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
                            "A wire with glowing bulbs that sways in the wind.",
                            "Провод с лампочками, качающийся на ветру.",
                        ),
                        garland.enabled,
                        Message::GarlandToggled,
                        true,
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
                    self.toggle_row(
                        SwitchId::GarlandSnow,
                        self.t("Snow on wire", "Снег на проводе"),
                        self.t(
                            "Snow builds up and falls off when the wire shakes.",
                            "Снег копится и осыпается, когда провод качается.",
                        ),
                        garland.snow_on_wire,
                        Message::GarlandSnowToggled,
                        garland.enabled,
                    ),
                    slider_row(
                        self.t("Opacity", "Непрозрачность"),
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
                self.t("Click effects", "Эффекты клика"),
                vec![
                    self.toggle_row(
                        SwitchId::ClickEffects,
                        self.t("Bursts on click", "Вспышки по клику"),
                        self.t(
                            "Fireworks or snowflakes at the pointer, with an air puff.",
                            "Фейерверк или снежинки у курсора с воздушной волной.",
                        ),
                        click.enabled,
                        Message::ClickEffectsToggled,
                        true,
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
                    slider_row(
                        self.t("Scale", "Масштаб"),
                        "",
                        format!("{:.2}×", click.scale),
                        0.4..=2.0,
                        click.scale,
                        0.05,
                        Message::ClickScaleChanged,
                        click.enabled,
                    ),
                    hint(self.t(
                        "Left click on X11 and Windows. On KDE Wayland press Meta+Shift+F; on GNOME use the panel menu.",
                        "ЛКМ в X11 и Windows. В KDE Wayland — Meta+Shift+F; в GNOME — меню на панели.",
                    )),
                ],
            ),
            group(
                self.t("Sound effects", "Звуковые эффекты"),
                vec![
                    self.toggle_row(
                        SwitchId::Audio,
                        self.t("Sound", "Звуки"),
                        self.t(
                            "Icicle snaps, snow bursts, brushes and fireworks.",
                            "Щелчки сосулек, снежные удары, шорох и фейерверки.",
                        ),
                        audio.enabled,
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
                        audio.enabled,
                    ),
                    control_row(
                        self.t("Output device", "Устройство вывода"),
                        self.t(
                            "System default follows the active desktop audio output.",
                            "Системное по умолчанию следует за активным выходом системы.",
                        ),
                        pick_list(audio_choices, selected_audio, |choice| {
                            Message::AudioDeviceSelected(choice.device)
                        })
                        .style(pick_list_style(audio.enabled))
                        .menu_style(styled_menu)
                        .text_size(13)
                        .padding([6, 12])
                        .width(Length::Fixed(280.0)),
                        audio.enabled,
                    ),
                ],
            ),
        ]
        .spacing(24)
        .into()
    }
}
