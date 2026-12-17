//! The locked push-button primitive.
use super::tokens::{Elevation, Motion, Radius, Size, Space};
use crate::ui::{icons, roles, theme::Palette};
use rune::{Color, Cursor, El, el, row};
use rune_kit::State as ControlState;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonVariant {
    Primary,
    Neutral,
    Danger,
    Ghost,
}

pub(crate) struct ButtonPaint {
    pub ink: Color,
    pub fill: Color,
    pub hover: Color,
    pub pressed: Color,
    pub border: Option<Color>,
}

pub(crate) fn paint(variant: ButtonVariant, p: Palette) -> ButtonPaint {
    let ink = match variant {
        ButtonVariant::Primary => p.button_ink,
        ButtonVariant::Danger => p.danger,
        ButtonVariant::Neutral | ButtonVariant::Ghost => p.ink,
    };
    let fill = match variant {
        ButtonVariant::Primary => p.button_fill,
        ButtonVariant::Neutral => p.card,
        ButtonVariant::Danger => p.chip,
        ButtonVariant::Ghost => Color::TRANSPARENT,
    };
    let (hover, pressed) = if matches!(variant, ButtonVariant::Primary) {
        (p.button_primary_hover, p.button_primary_pressed)
    } else {
        (p.button_hover, p.button_pressed)
    };
    ButtonPaint {
        ink,
        fill,
        hover,
        pressed,
        border: match variant {
            ButtonVariant::Neutral => Some(p.button_border),
            ButtonVariant::Danger => Some(p.danger_border),
            ButtonVariant::Primary | ButtonVariant::Ghost => None,
        },
    }
}

pub(crate) fn stateful_shell(
    mut e: El,
    state: ControlState,
    paint: &ButtonPaint,
    radius: f32,
    p: Palette,
) -> El {
    e = e
        .fill(paint.fill)
        .hover(paint.hover)
        .press(paint.pressed)
        .press_scale(Motion::PRESS)
        .focus_ring(2.0, 2.0, p.accent);
    if let Some(border) = paint.border {
        e = e.border(Elevation::RING_SPREAD, border);
    }
    let overlay = match state {
        ControlState::Hover => Some(paint.hover),
        ControlState::Pressed => Some(paint.pressed),
        _ => None,
    };
    if let Some(overlay) = overlay {
        e = e.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(overlay)
                .radius(radius),
        );
    }
    match state {
        ControlState::Disabled => e.disabled(true).inert().dim(0.5),
        ControlState::Focus => e.outline(2.0, 2.0, p.accent),
        _ => e,
    }
}

pub fn button(label: impl Into<String>, variant: ButtonVariant, p: Palette) -> El {
    button_with_state(label, variant, ControlState::Rest, p)
}

pub(crate) fn button_with_state(
    label: impl Into<String>,
    variant: ButtonVariant,
    state: ControlState,
    p: Palette,
) -> El {
    let label = label.into();
    let paint = paint(variant, p);
    let base = row()
        .h(Size::CONTROL)
        .px(Space::X12)
        .gap(Space::X6)
        .center()
        .radius(Radius::BUTTON)
        .child(
            icons::styled(label.clone(), roles::CONTROL.medium().style(), paint.ink).max_lines(1),
        )
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer);
    stateful_shell(base, state, &paint, Radius::BUTTON, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    fn fixture(_: &Palette, _: &mut Cx<Palette>) -> El {
        let p = theme::palette(false);
        col()
            .items_start()
            .child(button("Save", ButtonVariant::Neutral, p).key("button"))
    }

    #[test]
    fn button_geometry_reads_tokens() {
        let p = theme::palette(false);
        let mut rt = Runtime::with_text(p, fixture, (180.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("button"))
            .expect("button");
        assert_eq!(element.rect[3], Size::CONTROL);
        assert_eq!(element.radius, Radius::BUTTON);
        let text = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("Save"))
            .expect("label");
        assert_eq!(text.rect[0] - element.rect[0], Space::X12);
    }
}
