//! The locked square icon-button primitive.
use super::button::{self, ButtonVariant};
use super::tokens::{Radius, Size, Space};
use crate::ui::{icons, theme::Palette};
use rune::{Cursor, El, row};
use rune_kit::State as ControlState;

pub fn icon_button(
    icon: &'static rune::Icon,
    label: impl Into<String>,
    variant: ButtonVariant,
    p: Palette,
) -> El {
    icon_button_with_state(icon, label, variant, ControlState::Rest, p)
}

pub(crate) fn icon_button_with_state(
    icon: &'static rune::Icon,
    label: impl Into<String>,
    variant: ButtonVariant,
    state: ControlState,
    p: Palette,
) -> El {
    let label = label.into();
    let mut paint = button::paint(variant, p);
    if matches!(variant, ButtonVariant::Neutral) {
        paint.ink = p.soft;
        paint.border = None;
    }
    if !matches!(variant, ButtonVariant::Primary) {
        paint.fill = rune::Color::TRANSPARENT;
    }
    let base = row()
        .size(Size::ICON_BUTTON, Size::ICON_BUTTON)
        .center()
        .radius(Radius::ICON_BUTTON)
        .child(icons::draw(icon, Size::ICON_BUTTON / 2.0, paint.ink))
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .cursor(Cursor::Pointer);
    button::stateful_shell(base, state, &paint, Radius::ICON_BUTTON, p)
}

/// The ringed back control shared by the live and meeting note headers.
pub fn back_button(label: impl Into<String>, p: Palette) -> El {
    let label = label.into();
    let paint = button::paint(ButtonVariant::Neutral, p);
    let base = row()
        .size(Size::NAV, Size::NAV)
        .center()
        .radius(Radius::BUTTON)
        .child(icons::draw(&icons::CHEVRON_LEFT, Space::X18, p.soft).a11y_hidden())
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .cursor(Cursor::Pointer);
    button::stateful_shell(base, ControlState::Rest, &paint, Radius::BUTTON, p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{icons, theme};
    use rune::{Cx, Env, Runtime, col, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    fn fixture(_: &Palette, _: &mut Cx<Palette>) -> El {
        let p = theme::palette(false);
        col().child(
            icon_button(&icons::SEARCH, "Search", ButtonVariant::Neutral, p).key("icon-button"),
        )
    }

    #[test]
    fn icon_button_geometry_reads_tokens() {
        let p = theme::palette(false);
        let mut rt = Runtime::with_text(p, fixture, (80.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("icon-button"))
            .expect("icon button");
        assert_eq!(element.rect[2], Size::ICON_BUTTON);
        assert_eq!(element.rect[3], Size::ICON_BUTTON);
        assert_eq!(element.radius, Radius::ICON_BUTTON);
    }

    #[test]
    fn back_button_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |_: &Palette, _: &mut Cx<Palette>| {
            let p = theme::palette(false);
            col().child(back_button("Back to Notes", p).key("back-button"))
        };
        let mut rt = Runtime::with_text(p, view, (80.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("back-button"))
            .expect("back button");
        assert_eq!(element.rect[2], Size::NAV);
        assert_eq!(element.rect[3], Size::NAV);
        assert_eq!(element.radius, Radius::BUTTON);
        assert_eq!(element.label.as_deref(), Some("Back to Notes"));
        assert_eq!(element.help, element.label);
    }
}
