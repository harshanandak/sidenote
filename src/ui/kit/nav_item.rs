//! The locked sidebar navigation-item primitive.
use super::tokens::{Radius, Space, corner};
use crate::ui::{roles, theme::Palette};
use rune::{Cursor, El, row};

pub const ROW_H: f32 = 32.0;
pub const ROW_PAD: f32 = Space::X10;
pub const ROW_GAP: f32 = Space::X0;
pub const ICON_SLOT: f32 = Space::X16;
pub const ITEM_GAP: f32 = Space::X10;
pub const ROW_RADIUS: f32 = Radius::NAV;

pub fn icon_slot(icon: El) -> El {
    row().w(ICON_SLOT).h(ICON_SLOT).center().child(icon)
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
    state: NavItemState,
    muted: bool,
    p: Palette,
) -> El {
    let selected = matches!(state, NavItemState::Selected);
    let ink = if selected {
        p.ink
    } else if muted {
        p.soft
    } else {
        p.body
    };
    styled_nav_item(label, leading, trailing, state, roles::NAV, ink, p)
}

pub(in crate::ui) fn styled_nav_item(
    label: impl Into<String>,
    leading: Option<El>,
    trailing: Option<El>,
    state: NavItemState,
    role: roles::Role,
    ink: rune::Color,
    p: Palette,
) -> El {
    let label = label.into();
    let selected = matches!(state, NavItemState::Selected);
    let role = if selected { role.bold() } else { role };
    let mut item = row()
        .w_full()
        .h(ROW_H)
        .gap(ITEM_GAP)
        .items_center()
        .px(ROW_PAD)
        .radius(corner(ROW_RADIUS))
        .fill(if selected { p.sel } else { p.side })
        .role("button")
        .label(label.clone())
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .children(leading.map(icon_slot))
        .child(role.line(label, ink).grow(1.0).min_w(0.0))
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
                Some(el().key("leading").size(ICON_SLOT, ICON_SLOT)),
                None,
                NavItemState::Selected,
                false,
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
        assert_eq!(row[3], ROW_H);
        assert_eq!(element.radius, ROW_RADIUS);
        assert_eq!(element.fill, p.sel);
        assert_eq!(leading[0] - row[0], ROW_PAD);
        assert_eq!(leading[2], ICON_SLOT);
        assert_eq!(text.rect[0] - leading[0] - leading[2], ITEM_GAP);
    }

    #[test]
    fn muted_nav_item_uses_same_grid_and_soft_ink() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            col().child(
                nav_item("Home", None, None, NavItemState::Rest, true, *p).key("muted-nav-item"),
            )
        };
        let mut rt = Runtime::with_text(p, view, (240.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let row = rt.presented("muted-nav-item").expect("nav item").0;
        let elements = rt.elements();
        let text = elements
            .iter()
            .find(|e| e.text.as_deref() == Some("Home"))
            .expect("label");
        assert_eq!(row[3], ROW_H);
        assert_eq!(text.rect[0] - row[0], ROW_PAD);
        assert_eq!(text.text_color, Some(p.soft));
    }
}
