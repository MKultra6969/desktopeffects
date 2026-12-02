//! Animated on/off switch as a custom widget: fixed 36x20 layout, so a per-frame `pos`
//! change only repaints and never relayouts.

use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse};
use iced::{Background, Border, Color, Event, Length, Rectangle, Size};

use crate::state::Message;
use crate::theme::{
    ACCENT, ACCENT_HOVER, BG_CONTROL, BG_CONTROL_HOVER, BORDER_STRONG, BORDER_SUBTLE, KNOB_OFF,
    TEXT_MUTED, TEXT_PRIMARY,
};

const WIDTH: f32 = 36.0;
const HEIGHT: f32 = 20.0;
const KNOB: f32 = 14.0;
/// 1px track border plus 2px inset on each side.
const INSET: f32 = 3.0;
/// Distance the knob travels from off to on position.
const TRAVEL: f32 = WIDTH - 2.0 * INSET - KNOB;

fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// `pos` is 0.0 (off) ..= 1.0 (on), animated by the caller. `msg` is `None` when inert.
pub(crate) fn switch<'a>(pos: f32, enabled: bool, msg: Option<Message>) -> iced::Element<'a, Message> {
    iced::Element::new(Switch { pos, enabled, msg })
}

struct Switch {
    pos: f32,
    enabled: bool,
    msg: Option<Message>,
}

impl Switch {
    fn hovered(&self, layout: iced::advanced::Layout<'_>, cursor: mouse::Cursor) -> bool {
        self.enabled && cursor.is_over(layout.bounds())
    }
}

impl Widget<Message, iced::Theme, iced::Renderer> for Switch {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(WIDTH), Length::Fixed(HEIGHT))
    }

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<bool>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(false)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(Size::new(WIDTH, HEIGHT))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let hovered = self.hovered(layout, cursor);
        // Stored hover flag exists only so a hover change requests a repaint.
        let was_hovered = tree.state.downcast_mut::<bool>();
        if *was_hovered != hovered {
            *was_hovered = hovered;
            shell.request_redraw();
        }

        let pressed = matches!(event, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        if let (true, true, Some(msg)) = (pressed, hovered, &self.msg) {
            shell.publish(msg.clone());
            shell.capture_event();
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.hovered(layout, cursor) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let pos = self.pos;
        let (track, border, knob) = if self.enabled {
            let hot = self.hovered(layout, cursor);
            let off = if hot { BG_CONTROL_HOVER } else { BG_CONTROL };
            let on = if hot { ACCENT_HOVER } else { ACCENT };
            (
                mix(off, on, pos),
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

        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border {
                    color: border,
                    width: 1.0,
                    radius: (HEIGHT / 2.0).into(),
                },
                ..renderer::Quad::default()
            },
            Background::Color(track),
        );

        let knob_bounds = Rectangle {
            x: bounds.x + INSET + TRAVEL * pos,
            y: bounds.y + (HEIGHT - KNOB) / 2.0,
            width: KNOB,
            height: KNOB,
        };
        renderer.fill_quad(
            renderer::Quad {
                bounds: knob_bounds,
                border: Border {
                    radius: (KNOB / 2.0).into(),
                    ..Border::default()
                },
                ..renderer::Quad::default()
            },
            Background::Color(knob),
        );
    }
}
