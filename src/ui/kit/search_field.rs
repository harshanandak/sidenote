//! The locked search-field shell. Text entry wiring stays with the screen that
//! adopts it; this primitive owns the benchmark geometry and placeholder.
use super::tokens::{Elevation, Radius, Size, Space, corner};
use crate::ui::roles;
use crate::ui::theme::Palette;
use rune::{El, IntoTextStr, TextStyle, row, text};

pub fn search_field(placeholder: impl IntoTextStr, leading: Option<El>, p: Palette) -> El {
    let field = row()
        .w(Size::SEARCH_W)
        .h(Size::CONTROL)
        .px(Space::X10)
        .gap(Space::X7)
        .items_center()
        .radius(corner(Radius::ROW))
        .fill(p.chip)
        .children(leading)
        .child(
            text(placeholder)
                .font(roles::control_style(
                    TextStyle::new(12.0, 400.0).lh(Size::CONTROL),
                ))
                .color(p.faint),
        );
    if p.is_dark() {
        field.border(Elevation::RING_SPREAD, p.field_line)
    } else {
        field
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, el, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn search_field_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().child(
                search_field("Search", Some(el().key("icon").size(14.0, 14.0)), p).key("search"),
            )
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let rect = rt.presented("search").expect("search").0;
        assert_eq!((rect[2], rect[3]), (Size::SEARCH_W, Size::CONTROL));
        let icon = rt.presented("icon").expect("icon").0;
        assert_eq!(icon[0] - rect[0], Space::X10);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("search"))
            .expect("search");
        assert_eq!(element.radius, Radius::ROW);
        assert_eq!(element.fill, p.chip);
        assert_eq!(element.border_color, None);
    }

    #[test]
    fn dark_search_field_edge_is_the_field_line() {
        let p = theme::palette(true);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().child(search_field("Search", None, p).key("search"))
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("search"))
            .expect("search");
        assert_eq!(element.fill, p.chip);
        assert_eq!(element.border_color, Some(p.field_line));
    }
}
