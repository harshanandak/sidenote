//! The locked menu primitive: the floating surface, its items and separators.
use super::tokens::{Elevation, Radius, Size, Space, corner};
use crate::ui::{icons, roles, theme::Palette};
use rune::{Cursor, El, Icon, col, el, row};

/// The menu surface look, without anchoring or scrolling. Widget code chains the
/// popover wiring (key, role, modal, anchor, motion) onto the returned column.
pub fn menu_surface(p: Palette) -> El {
    let mut surface = col()
        .min_h(0.0)
        .padding(Space::X5)
        .radius(corner(Radius::MENU))
        .clip_rounded(corner(Radius::MENU))
        .fill(p.raised);
    for shadow in Elevation::float(p.line, p.shadow) {
        surface = surface.box_shadow(shadow);
    }
    surface
}

pub fn menu_separator(p: Palette) -> El {
    el().h(Elevation::RING_SPREAD)
        .my(Space::X5)
        .mx(Space::X6)
        .fill(p.line)
        .a11y_hidden()
}

/// One menu item. `detail` adds the two-line form; `danger` paints the label and
/// icon in the danger colour.
pub fn menu_item(
    name: impl Into<String>,
    detail: Option<&str>,
    icon: Option<&'static Icon>,
    shortcut: Option<&str>,
    danger: bool,
    p: Palette,
) -> El {
    let name = name.into();
    let ink = if danger { p.danger } else { p.ink };
    let glyph_ink = if danger { p.danger } else { p.soft };
    let title = roles::NAV.line(&name, ink);
    item_with_title(name, title, detail, icon, shortcut, glyph_ink, p)
}

pub(in crate::ui) fn choice_item(name: String, detail: Option<&str>, p: Palette) -> El {
    let title = roles::NAV.choice_name(&name, p.ink);
    item_with_title(name, title, detail, None, None, p.soft, p)
}

fn item_with_title(
    name: String,
    title: El,
    detail: Option<&str>,
    icon: Option<&'static Icon>,
    shortcut: Option<&str>,
    glyph_ink: rune::Color,
    p: Palette,
) -> El {
    let mut text = col()
        .grow(1.0)
        .shrink()
        .gap(Space::X1)
        .a11y_hidden()
        .child(title.key("label"));
    let mut entry = row()
        .role("menuitem")
        .label(name)
        .radius(corner(Radius::MENU_ITEM))
        .px(Space::X10)
        .gap(Space::X9)
        .items_center()
        .focusable(true)
        .no_focus_ring()
        .cursor(Cursor::Pointer)
        .children(icon.map(|glyph| icons::draw(glyph, 16.0, glyph_ink).a11y_hidden()));
    if let Some(detail) = detail {
        text = text.child(
            roles::META
                .wrap(detail, p.faint)
                .min_w(0.0)
                .key("description"),
        );
        entry = entry.description(detail).min_h(40.0).py(Space::X5);
    } else {
        entry = entry.h(Size::NAV);
    }
    entry = entry.child(text);
    if let Some(shortcut) = shortcut {
        entry = entry
            .shortcut_hint(shortcut)
            .child(roles::META.line(shortcut, p.faint).a11y_hidden());
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn menu_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            menu_surface(p)
                .key("menu")
                .child(menu_item("Rename", None, None, None, false, p).key("item"))
                .child(menu_separator(p).key("sep"))
                .child(
                    menu_item("Delete", Some("Remove the meeting."), None, None, true, p)
                        .key("danger"),
                )
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 240.0), Env::default(), text_system());
        rt.frame(0.0);
        let menu = rt.presented("menu").expect("menu").0;
        let item = rt.presented("item").expect("item").0;
        assert_eq!(
            (item[0] - menu[0], item[1] - menu[1]),
            (Space::X5, Space::X5)
        );
        assert_eq!(item[3], Size::NAV);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("menu"))
            .expect("menu");
        assert_eq!(element.radius, Radius::MENU);
        let danger = rt.presented("danger").expect("danger").0;
        assert_eq!(danger[3], 18.0 + Space::X1 + 16.0 + 2.0 * Space::X5);
    }
}
