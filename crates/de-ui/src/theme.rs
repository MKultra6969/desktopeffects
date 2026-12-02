//! Palette, layout/timing constants and the iced style functions (DESIGN.md).

use std::time::Duration;

use iced::border::Radius;
use iced::font::Weight;
use iced::theme::Palette;
use iced::widget::{button, container, pick_list, rule, scrollable, slider, text_input};
use iced::{Background, Border, Color, Font, Shadow, Theme, Vector};

// ---------- Palette (DESIGN.md §1) ----------
pub(crate) const BG_WINDOW: Color = Color::from_rgb8(0x10, 0x13, 0x14);
pub(crate) const BG_SIDEBAR: Color = Color::from_rgb8(0x14, 0x19, 0x1B);
pub(crate) const BG_CARD: Color = Color::from_rgb8(0x19, 0x1F, 0x21);
pub(crate) const BG_CONTROL: Color = Color::from_rgb8(0x22, 0x29, 0x2C);
pub(crate) const BG_CONTROL_HOVER: Color = Color::from_rgb8(0x2B, 0x34, 0x38);
pub(crate) const BG_FLOATING_BAR: Color = Color::from_rgb8(0x1D, 0x25, 0x27);

pub(crate) const BORDER_SUBTLE: Color = Color::from_rgb8(0x26, 0x2E, 0x31);
pub(crate) const BORDER_DIVIDER: Color = Color::from_rgb8(0x20, 0x27, 0x2A);
pub(crate) const BORDER_STRONG: Color = Color::from_rgb8(0x34, 0x40, 0x44);

pub(crate) const ACCENT: Color = Color::from_rgb8(0x02, 0x5E, 0x5E);
pub(crate) const ACCENT_HOVER: Color = Color::from_rgb8(0x0B, 0x73, 0x73);
pub(crate) const ACCENT_BRIGHT: Color = Color::from_rgb8(0x26, 0x96, 0x96);
pub(crate) const ACCENT_SUBTLE: Color = Color::from_rgba8(0x02, 0x5E, 0x5E, 0.24);

pub(crate) const TEXT_PRIMARY: Color = Color::from_rgb8(0xEC, 0xF1, 0xF1);
pub(crate) const TEXT_SECONDARY: Color = Color::from_rgb8(0x9A, 0xA6, 0xA9);
pub(crate) const TEXT_MUTED: Color = Color::from_rgb8(0x6C, 0x78, 0x7B);
pub(crate) const TEXT_ON_ACCENT: Color = Color::from_rgb8(0xF2, 0xF7, 0xF7);
pub(crate) const KNOB_OFF: Color = Color::from_rgb8(0x8A, 0x96, 0x99);

pub(crate) const STATUS_ACTIVE: Color = Color::from_rgb8(0x2E, 0x9E, 0x76);
pub(crate) const STATUS_WARN: Color = Color::from_rgb8(0xC8, 0xA8, 0x6B);
pub(crate) const STATUS_DANGER: Color = Color::from_rgb8(0xC4, 0x80, 0x78);

pub(crate) const SEMIBOLD: Font = Font {
    weight: Weight::Semibold,
    ..Font::DEFAULT
};

pub(crate) const NO_SHADOW: Shadow = Shadow {
    color: Color::TRANSPARENT,
    offset: Vector::ZERO,
    blur_radius: 0.0,
};

pub(crate) const CARD_RADIUS: f32 = 10.0;
pub(crate) const CONTENT_MAX_WIDTH: f32 = 680.0;
pub(crate) const SIDEBAR_WIDTH: f32 = 216.0;
pub(crate) const SLIDER_WIDTH: f32 = 200.0;
pub(crate) const VALUE_WIDTH: f32 = 80.0;
/// Keeps the last card scrollable above the floating save bar.
pub(crate) const BAR_CLEARANCE: f32 = 84.0;

// Animation timings (DESIGN.md §8).
pub(crate) const BAR_IN: Duration = Duration::from_millis(170);
pub(crate) const BAR_OUT: Duration = Duration::from_millis(140);
pub(crate) const BAR_SLIDE: f32 = 16.0;
pub(crate) const SAVED_FLASH: Duration = Duration::from_millis(800);
pub(crate) const SWITCH_DURATION: Duration = Duration::from_millis(120);

pub(crate) fn build_theme() -> Theme {
    Theme::custom(
        "DesktopEffects",
        Palette {
            background: BG_WINDOW,
            text: TEXT_PRIMARY,
            primary: ACCENT,
            success: STATUS_ACTIVE,
            warning: STATUS_WARN,
            danger: STATUS_DANGER,
        },
    )
}

// ---------- Styles ----------

pub(crate) fn fill_style(bg: Color, border: Color, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border,
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub(crate) fn nav_button_style(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if active {
                ACCENT_SUBTLE
            } else if hovered {
                BG_CONTROL
            } else {
                Color::TRANSPARENT
            })),
            text_color: if active || hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
            border: Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

pub(crate) fn segment_button_style(
    active: bool,
    enabled: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = enabled && matches!(status, button::Status::Hovered | button::Status::Pressed);
        let (bg, fg, border) = match (enabled, active) {
            (false, true) => (BG_CONTROL_HOVER, TEXT_MUTED, Color::TRANSPARENT),
            (false, false) => (Color::TRANSPARENT, TEXT_MUTED, Color::TRANSPARENT),
            (true, true) => (ACCENT_SUBTLE, TEXT_PRIMARY, ACCENT_BRIGHT),
            (true, false) if hovered => (BG_CONTROL_HOVER, TEXT_PRIMARY, Color::TRANSPARENT),
            (true, false) => (Color::TRANSPARENT, TEXT_SECONDARY, Color::TRANSPARENT),
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg,
            border: Border {
                color: border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}

/// Row inside a card; `first`/`last` keep the hover fill inside the card's rounded corners.
pub(crate) fn list_button_style(first: bool, last: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let r = CARD_RADIUS - 1.0;
        button::Style {
            background: Some(Background::Color(if hovered {
                BG_CONTROL
            } else {
                Color::TRANSPARENT
            })),
            text_color: TEXT_PRIMARY,
            border: Border {
                radius: Radius {
                    top_left: if first { r } else { 0.0 },
                    top_right: if first { r } else { 0.0 },
                    bottom_right: if last { r } else { 0.0 },
                    bottom_left: if last { r } else { 0.0 },
                },
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Primary,
    Secondary,
    Ghost,
}

pub(crate) fn action_button_style(kind: Kind) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let disabled = matches!(status, button::Status::Disabled);
        let (bg, fg, border) = match kind {
            Kind::Primary if disabled => (BG_CONTROL, TEXT_MUTED, Color::TRANSPARENT),
            Kind::Primary => (
                if hovered { ACCENT_HOVER } else { ACCENT },
                TEXT_ON_ACCENT,
                Color::TRANSPARENT,
            ),
            Kind::Secondary if disabled => (BG_CONTROL, TEXT_MUTED, BORDER_SUBTLE),
            Kind::Secondary => (
                if hovered { BG_CONTROL_HOVER } else { BG_CONTROL },
                TEXT_PRIMARY,
                BORDER_SUBTLE,
            ),
            Kind::Ghost if disabled => (Color::TRANSPARENT, TEXT_MUTED, Color::TRANSPARENT),
            Kind::Ghost => (
                if hovered { BG_CONTROL_HOVER } else { Color::TRANSPARENT },
                if hovered { TEXT_PRIMARY } else { TEXT_SECONDARY },
                Color::TRANSPARENT,
            ),
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg,
            border: Border {
                color: border,
                width: 1.0,
                radius: 7.0.into(),
            },
            ..Default::default()
        }
    }
}

pub(crate) fn chip_button_style(_theme: &Theme, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(Background::Color(if hovered { BG_CONTROL_HOVER } else { BG_CONTROL })),
        text_color: if hovered { STATUS_DANGER } else { TEXT_PRIMARY },
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub(crate) fn slider_style(enabled: bool) -> impl Fn(&Theme, slider::Status) -> slider::Style {
    move |_theme: &Theme, status: slider::Status| {
        let active = enabled && matches!(status, slider::Status::Hovered | slider::Status::Dragged);
        slider::Style {
            rail: slider::Rail {
                backgrounds: (
                    Background::Color(if enabled { ACCENT_BRIGHT } else { BORDER_STRONG }),
                    Background::Color(if enabled { BORDER_STRONG } else { BG_CONTROL }),
                ),
                width: 3.0,
                border: Border {
                    radius: 999.0.into(),
                    ..Default::default()
                },
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Circle {
                    radius: if active { 7.5 } else { 7.0 },
                },
                background: Background::Color(if enabled { TEXT_PRIMARY } else { KNOB_OFF }),
                border_width: if enabled { 0.0 } else { 1.0 },
                border_color: BG_CARD,
            },
        }
    }
}

pub(crate) fn styled_text_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT_BRIGHT,
        text_input::Status::Hovered => BORDER_STRONG,
        _ => BORDER_SUBTLE,
    };
    text_input::Style {
        background: Background::Color(BG_CONTROL),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 7.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: Color { a: 0.40, ..ACCENT_BRIGHT },
    }
}

pub(crate) fn pick_list_style(enabled: bool) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |_theme: &Theme, status: pick_list::Status| {
        let active = enabled
            && matches!(status, pick_list::Status::Hovered | pick_list::Status::Opened { .. });
        pick_list::Style {
            text_color: if enabled { TEXT_PRIMARY } else { TEXT_MUTED },
            placeholder_color: TEXT_MUTED,
            handle_color: if enabled { TEXT_SECONDARY } else { TEXT_MUTED },
            background: Background::Color(BG_CONTROL),
            border: Border {
                color: if active { BORDER_STRONG } else { BORDER_SUBTLE },
                width: 1.0,
                radius: 7.0.into(),
            },
        }
    }
}

pub(crate) fn styled_menu(_theme: &Theme) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(BG_CARD),
        border: Border {
            color: BORDER_STRONG,
            width: 1.0,
            radius: 7.0.into(),
        },
        text_color: TEXT_PRIMARY,
        selected_text_color: TEXT_PRIMARY,
        selected_background: Background::Color(ACCENT_SUBTLE),
        shadow: NO_SHADOW,
    }
}

pub(crate) fn styled_scrollable(_theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let is_hovered = matches!(
        status,
        scrollable::Status::Hovered { is_vertical_scrollbar_hovered: true, .. }
            | scrollable::Status::Dragged { is_vertical_scrollbar_dragged: true, .. }
    );
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(if is_hovered { BORDER_STRONG } else { BORDER_SUBTLE }),
            border: Border {
                radius: 999.0.into(),
                ..Default::default()
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(BG_CARD),
            border: Border {
                color: BORDER_STRONG,
                width: 1.0,
                radius: 999.0.into(),
            },
            shadow: NO_SHADOW,
            icon: TEXT_SECONDARY,
        },
    }
}

pub(crate) fn rule_style(color: Color) -> impl Fn(&Theme) -> rule::Style {
    move |_theme: &Theme| rule::Style {
        color,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

pub(crate) fn card_style(theme: &Theme) -> container::Style {
    fill_style(BG_CARD, BORDER_SUBTLE, CARD_RADIUS)(theme)
}

pub(crate) fn faded_button(kind: Kind, alpha: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme: &Theme, status: button::Status| {
        let mut style = action_button_style(kind)(theme, status);
        let fade = |c: Color| Color { a: c.a * alpha, ..c };
        if let Some(Background::Color(c)) = style.background {
            style.background = Some(Background::Color(fade(c)));
        }
        style.text_color = fade(style.text_color);
        style.border.color = fade(style.border.color);
        style
    }
}
