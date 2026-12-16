//! The locked avatar primitive: a 20 point round initial tile, and its stack.
use super::tokens::{Radius, Size, Space};
use crate::ui::theme::Palette;
use rune::{El, IntoTextStr, TextStyle, row, text};

pub fn avatar(initials: impl IntoTextStr, p: Palette) -> El {
    row()
        .size(Size::AVATAR, Size::AVATAR)
        .radius(Radius::PILL)
        .fill(p.chip)
        .items_center()
        .justify_center()
        .child(
            text(initials)
                .font(TextStyle::new(10.0, 600.0).lh(10.0))
                .color(p.ink),
        )
}

/// Overlapping avatars with a page-coloured ring so each tile reads apart.
pub fn avatar_stack(initials: impl IntoIterator<Item = String>, p: Palette) -> El {
    row().children(initials.into_iter().enumerate().map(|(index, name)| {
        let tile = avatar(name, p).border(Space::X2, p.bg);
        if index == 0 {
            tile
        } else {
            tile.ml(-Space::X5)
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, row, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn avatar_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col()
                .items_start()
                .child(avatar("SL", p).key("avatar"))
                .child(row().child(avatar_stack(["AB".into(), "CD".into()], p).key("stack")))
        };
        let mut rt = Runtime::with_text(p, view, (160.0, 120.0), Env::default(), text_system());
        rt.frame(0.0);
        let rect = rt.presented("avatar").expect("avatar").0;
        assert_eq!((rect[2], rect[3]), (Size::AVATAR, Size::AVATAR));
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("avatar"))
            .expect("avatar");
        assert_eq!(element.radius, Radius::PILL);
        assert_eq!(element.fill, p.chip);
        let stack = rt.presented("stack").expect("stack").0;
        assert_eq!(stack[2], 2.0 * Size::AVATAR - Space::X5);
    }
}
