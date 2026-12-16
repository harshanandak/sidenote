//! The locked sidebar navigation-item primitive.
use super::tokens::{Radius, Size, Space};
use crate::ui::{roles, theme::Palette};
use rune::{Cursor, El, row};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavItemVariant {
    Regular,
    Compact,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavItemState {
    Rest,
    Selected,
}

pub fn nav_item(
    label: impl Into<String>,
    leading: Option<El>,
    trailing: Option<El>,
    variant: NavItemVariant,
    state: NavItemState,
    p: Palette,
) -> El {
    let label = label.into();
    let selected = matches!(state, NavItemState::Selected);
    let role = if selected {
        roles::NAV.bold()
    } else {
        roles::NAV
    };
    let ink = if selected {
        p.ink
    } else if matches!(variant, NavItemVariant::Regular) {
        p.body
    } else {
        p.soft
    };
    let (height, px) = match variant {
        NavItemVariant::Regular => (Size::NAV, Space::X10),
        NavItemVariant::Compact => (Size::CONTROL, Space::X8),
    };
    let mut item = row()
        .w_full()
        .h(height)
        .gap(Space::X9)
        .items_center()
        .px(px)
        .radius(Radius::NAV)
        .fill(if selected { p.sel } else { p.side })
        .role("button")
        .label(label.clone())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .children(leading)
        .child(role.line(label, ink).grow(1.0))
        .children(trailing);
    if !selected {
        item = item.hover(p.chip);
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, el, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    fn fixture(_: &Palette, _: &mut Cx<Palette>) -> El {
        let p = theme::palette(false);
        col().w_full().child(
            nav_item(
                "Home",
                Some(el().key("leading").size(14.0, 14.0)),
                None,
                NavItemVariant::Regular,
                NavItemState::Selected,
                p,
            )
            .key("nav-item"),
        )
    }

    #[test]
    fn nav_item_geometry_reads_tokens() {
        let p = theme::palette(false);
        let mut rt = Runtime::with_text(p, fixture, (240.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let row = rt.presented("nav-item").expect("nav item").0;
        let leading = rt.presented("leading").expect("leading").0;
        let elements = rt.elements();
        let text = elements
            .iter()
            .find(|e| e.text.as_deref() == Some("Home"))
            .expect("label");
        let element = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("nav-item"))
            .expect("nav element");
        assert_eq!(row[3], Size::NAV);
        assert_eq!(element.radius, Radius::NAV);
        assert_eq!(element.fill, p.sel);
        assert_eq!(leading[0] - row[0], Space::X10);
        assert_eq!(text.rect[0] - leading[0] - leading[2], Space::X9);
    }

    #[test]
    fn compact_nav_item_uses_compact_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            col().child(
                nav_item(
                    "Home",
                    None,
                    None,
                    NavItemVariant::Compact,
                    NavItemState::Rest,
                    *p,
                )
                .key("compact-nav-item"),
            )
        };
        let mut rt = Runtime::with_text(p, view, (240.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let row = rt.presented("compact-nav-item").expect("nav item").0;
        let elements = rt.elements();
        let text = elements
            .iter()
            .find(|e| e.text.as_deref() == Some("Home"))
            .expect("label");
        assert_eq!(row[3], Size::CONTROL);
        assert_eq!(text.rect[0] - row[0], Space::X8);
    }
}
