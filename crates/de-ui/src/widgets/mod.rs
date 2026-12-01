//! Generic building blocks shared by the settings tabs.

use iced::alignment::Horizontal;
use iced::widget::{button, column, container, row, rule, slider, space, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::icons::icon;
use crate::state::{Message, Tab};
use crate::theme::{
    BG_CONTROL, BORDER_SUBTLE, BORDER_DIVIDER, BORDER_STRONG, ACCENT, ACCENT_BRIGHT, TEXT_PRIMARY,
    TEXT_SECONDARY, TEXT_MUTED, KNOB_OFF, SEMIBOLD, CARD_RADIUS, CONTENT_MAX_WIDTH, SLIDER_WIDTH,
    VALUE_WIDTH, Kind, fill_style, nav_button_style, segment_button_style, action_button_style,
    chip_button_style, slider_style, styled_text_input, rule_style, card_style,
};

pub(crate) fn divider<'a>() -> Element<'a, Message> {
    rule::horizontal(1).style(rule_style(BORDER_DIVIDER)).into()
}

// ---------- Building blocks ----------

pub(crate) fn status_dot<'a>(color: Color) -> Element<'a, Message> {
    container(space::horizontal().width(8).height(8))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

pub(crate) fn nav_item<'a>(
    glyph: &'static [u8],
    label: &'a str,
    tab: Tab,
    current: Tab,
) -> Element<'a, Message> {
    let active = tab == current;
    button(
        row![
            icon(glyph, if active { ACCENT_BRIGHT } else { TEXT_SECONDARY }),
            text(label).size(14),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .on_press(Message::SelectTab(tab))
    .padding([8, 10])
    .width(Length::Fill)
    .style(nav_button_style(active))
    .into()
}

/// Drawn radio indicator; text glyphs (●/○) render at uneven widths across fonts.
pub(crate) fn radio_mark<'a>(active: bool) -> Element<'a, Message> {
    let dot = container(space::horizontal().width(6).height(6)).style(move |_| {
        container::Style {
            background: active.then_some(Background::Color(ACCENT_BRIGHT)),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    });
    container(dot)
        .center(16)
        .style(move |_| container::Style {
            border: Border {
                color: if active { ACCENT_BRIGHT } else { BORDER_STRONG },
                width: if active { 2.0 } else { 1.5 },
                radius: 999.0.into(),
            },
            ..Default::default()
        })
        .into()
}

pub(crate) fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Compact switch drawn from containers; `pos` is 0.0 (off) ..= 1.0 (on), animated by caller.
pub(crate) fn switch<'a>(pos: f32, enabled: bool, msg: Option<Message>) -> Element<'a, Message> {
    const WIDTH: f32 = 36.0;
    const HEIGHT: f32 = 20.0;
    const KNOB: f32 = 14.0;
    const INSET: f32 = 2.0;
    let (track, border, knob) = if enabled {
        (
            mix(BG_CONTROL, ACCENT, pos),
            mix(BORDER_STRONG, ACCENT, pos),
            mix(KNOB_OFF, TEXT_PRIMARY, pos),
        )
    } else {
        (
            mix(BG_CONTROL, Color { a: 0.45, ..ACCENT }, pos),
            mix(BORDER_SUBTLE, Color::TRANSPARENT, pos),
            TEXT_MUTED,
        )
    };
    // 1px border + inset on each side.
    let travel = WIDTH - 2.0 * (INSET + 1.0) - KNOB;
    let knob = container(space::horizontal().width(KNOB).height(KNOB)).style(move |_| {
        container::Style {
            background: Some(Background::Color(knob)),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    });
    let track = container(row![space::horizontal().width(travel * pos), knob])
        .padding(INSET + 1.0)
        .width(WIDTH)
        .height(HEIGHT)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(track)),
            border: Border {
                color: border,
                width: 1.0,
                radius: 999.0.into(),
            },
            ..Default::default()
        });
    button(track)
        .on_press_maybe(msg)
        .padding(0)
        .style(|_, _| button::Style::default())
        .into()
}

/// Stepped drop shadow (rgba 0,0,0 ≈0.45 at the edge, offset down) built from nested quads.
/// A blurred `Shadow` here got painted over the bar by tiny-skia's partial redraws.
pub(crate) fn soft_shadow<'a>(content: impl Into<Element<'a, Message>>, alpha: f32) -> Element<'a, Message> {
    let mut el: Element<'a, Message> = content.into();
    for ring in 1..=3u8 {
        let grow = f32::from(ring);
        el = container(el)
            .padding(Padding {
                top: 0.0,
                right: 2.0,
                bottom: 3.0,
                left: 2.0,
            })
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    0.0,
                    0.0,
                    0.0,
                    0.15 * alpha,
                ))),
                border: Border {
                    radius: (CARD_RADIUS + 2.0 * grow).into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into();
    }
    container(el)
        .width(Length::Fill)
        .max_width(CONTENT_MAX_WIDTH + 12.0)
        .into()
}

pub(crate) fn btn<'a>(label: &'a str, kind: Kind, msg: Option<Message>) -> button::Button<'a, Message> {
    button(text(label).size(13))
        .on_press_maybe(msg)
        .padding([7, 14])
        .style(action_button_style(kind))
}

pub(crate) fn icon_btn<'a>(
    glyph: &'static [u8],
    label: &'a str,
    kind: Kind,
    msg: Option<Message>,
) -> Element<'a, Message> {
    let color = if msg.is_some() { TEXT_SECONDARY } else { TEXT_MUTED };
    button(
        row![icon(glyph, color), text(label).size(13)]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .on_press_maybe(msg)
    .padding([6, 10])
    .style(action_button_style(kind))
    .into()
}

pub(crate) fn compact_btn<'a>(glyph: &'static [u8], label: &'a str, msg: Option<Message>) -> Element<'a, Message> {
    let color = if msg.is_some() { TEXT_SECONDARY } else { TEXT_MUTED };
    button(
        container(
            row![
                icon(glyph, color),
                text(label).size(12).wrapping(iced::widget::text::Wrapping::None),
            ]
            .spacing(4)
                .align_y(Alignment::Center),
        )
        .center_x(Length::Fill),
    )
    .on_press_maybe(msg)
    .padding([7, 2])
    .width(Length::Fill)
    .style(action_button_style(Kind::Secondary))
    .into()
}

pub(crate) fn small_btn<'a>(label: &'a str, msg: Message) -> Element<'a, Message> {
    button(text(label).size(12))
        .on_press(msg)
        .padding([4, 10])
        .style(action_button_style(Kind::Ghost))
        .into()
}

/// Segmented control with 1px dividers; disabled segments stay visible but inert.
pub(crate) fn segmented<'a>(items: Vec<(&'a str, bool, Message)>, enabled: bool) -> Element<'a, Message> {
    let mut r = row![].align_y(Alignment::Center);
    for (i, (label, active, msg)) in items.into_iter().enumerate() {
        if i > 0 {
            r = r.push(
                container(rule::vertical(1).style(rule_style(BORDER_STRONG))).height(16),
            );
        }
        r = r.push(
            button(text(label).size(13).width(Length::Fill).center())
                .on_press_maybe(enabled.then_some(msg))
                .padding([6, 6])
                .width(Length::Fill)
                .style(segment_button_style(active, enabled)),
        );
    }
    container(r)
        .padding(3)
        .style(fill_style(BG_CONTROL, BORDER_SUBTLE, 8.0))
        .width(Length::Fill)
        .into()
}

pub(crate) fn fps_segments<'a>(
    current: u32,
    on_select: impl Fn(u32) -> Message + 'a,
    special: (&'a str, u32),
    special_last: bool,
    enabled: bool,
) -> Element<'a, Message> {
    let mut items: Vec<(&'a str, bool, Message)> = [("30", 30), ("60", 60), ("120", 120), ("144", 144)]
        .into_iter()
        .map(|(label, fps)| (label, current == fps, on_select(fps)))
        .collect();
    let (label, value) = special;
    let item = (label, current == value, on_select(value));
    if special_last {
        items.push(item);
    } else {
        items.insert(0, item);
    }
    segmented(items, enabled)
}

pub(crate) fn titled<'a>(title: &'a str, body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![
        text(title).size(13).font(SEMIBOLD).color(TEXT_SECONDARY),
        body.into(),
    ]
    .spacing(8)
    .into()
}

/// A titled card: one setting per row, rows split by hairlines.
pub(crate) fn group<'a>(title: &'a str, items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut list = column![];
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            list = list.push(divider());
        }
        list = list.push(container(item).padding([12, 16]).width(Length::Fill));
    }
    titled(title, container(list).style(card_style).width(Length::Fill))
}

pub(crate) fn hint<'a>(content: &'a str) -> Element<'a, Message> {
    text(content).size(12).color(TEXT_SECONDARY).into()
}

pub(crate) fn label_block<'a>(
    label: impl Into<String>,
    hint: impl Into<String>,
    enabled: bool,
) -> Element<'a, Message> {
    let hint = hint.into();
    let mut col = column![
        text(label.into())
            .size(14)
            .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED })
    ]
    .spacing(2)
    .width(Length::Fill);
    if !hint.is_empty() {
        col = col.push(
            text(hint)
                .size(12)
                .color(if enabled { TEXT_SECONDARY } else { TEXT_MUTED }),
        );
    }
    col.into()
}

pub(crate) fn stacked<'a>(
    top: impl Into<Element<'a, Message>>,
    bottom: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    column![top.into(), bottom.into()].spacing(10).into()
}

pub(crate) fn control_row<'a>(
    label: impl Into<String>,
    hint: impl Into<String>,
    control: impl Into<Element<'a, Message>>,
    enabled: bool,
) -> Element<'a, Message> {
    row![label_block(label, hint, enabled), control.into()]
        .spacing(16)
        .align_y(Alignment::Center)
        .into()
}

pub(crate) fn value_row<'a>(label: &'a str, value: String) -> Element<'a, Message> {
    row![
        text(label).size(14).color(TEXT_SECONDARY).width(Length::Fill),
        text(value).size(14).color(TEXT_PRIMARY),
    ]
    .spacing(16)
    .align_y(Alignment::Center)
    .into()
}

pub(crate) fn scale_hints<'a>(left: &'a str, right: &'a str) -> Element<'a, Message> {
    row![
        text(left).size(12).color(TEXT_SECONDARY),
        space::horizontal(),
        text(right).size(12).color(TEXT_SECONDARY),
    ]
    .into()
}

/// Inert sliders still render (dimmed) and route changes to `Noop`.
pub(crate) fn slider_widget<'a>(
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
    enabled: bool,
) -> iced::widget::Slider<'a, f32, Message> {
    slider(range, value, move |v| {
        if enabled { on_change(v) } else { Message::Noop }
    })
    .step(step)
    .style(slider_style(enabled))
}

pub(crate) fn value_text<'a>(value: String, enabled: bool) -> iced::widget::Text<'a> {
    text(value)
        .size(13)
        .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED })
}

/// One-line slider: label (fills, wraps) · slider (fixed) · value (fixed, right-aligned).
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_row<'a>(
    label: &'a str,
    hint: impl Into<String>,
    value_label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
    enabled: bool,
) -> Element<'a, Message> {
    row![
        label_block(label, hint, enabled),
        row![
            slider_widget(range, value, step, on_change, enabled).width(SLIDER_WIDTH),
            value_text(value_label, enabled)
                .width(VALUE_WIDTH)
                .align_x(Horizontal::Right),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    ]
    .spacing(16)
    .align_y(Alignment::Center)
    .into()
}

/// Two-line slider for scales with end labels or preset buttons underneath.
pub(crate) fn wide_slider<'a>(
    label: &'a str,
    value_label: String,
    slider: impl Into<Element<'a, Message>>,
    below: Element<'a, Message>,
    enabled: bool,
) -> Element<'a, Message> {
    column![
        row![
            label_block(label, "", enabled),
            value_text(value_label, enabled),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
        slider.into(),
        below,
    ]
    .spacing(8)
    .into()
}

/// Text field + "Добавить" + removable chips for an app-class list.
#[allow(clippy::too_many_arguments)]
pub(crate) fn list_editor<'a>(
    label: &'a str,
    hint_text: &'a str,
    placeholder: &'a str,
    input: &'a str,
    on_input: fn(String) -> Message,
    on_add: Message,
    items: &'a [String],
    on_remove: fn(usize) -> Message,
) -> Element<'a, Message> {
    let can_add = !input.trim().is_empty();
    let mut col = column![
        label_block(label, hint_text, true),
        row![
            text_input(placeholder, input)
                .on_input(on_input)
                .on_submit(on_add.clone())
                .size(13)
                .padding([7, 10])
                .style(styled_text_input),
            btn("Добавить", Kind::Secondary, can_add.then_some(on_add)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(10);

    if !items.is_empty() {
        let mut chips = row![].spacing(6);
        for (idx, item) in items.iter().enumerate() {
            chips = chips.push(
                button(text(format!("{item}  ×")).size(12))
                    .on_press(on_remove(idx))
                    .padding([4, 10])
                    .style(chip_button_style),
            );
        }
        col = col.push(chips.wrap().vertical_spacing(6));
    }
    col.into()
}
