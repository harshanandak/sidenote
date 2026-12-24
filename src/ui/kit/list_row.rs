//! The locked list-row primitive.
use super::tokens::{Radius, Size, Space, corner, row_height};
use crate::ui::theme::Palette;
use rune::{El, row};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListRowVariant {
    Regular,
    Tall,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListRowState {
    Rest,
    Selected,
}

pub fn list_row(
    children: impl IntoIterator<Item = El>,
    variant: ListRowVariant,
    state: ListRowState,
    p: Palette,
) -> El {
    let row = shell(variant).children(children);
    match state {
        ListRowState::Selected => row.fill(p.sel),
        ListRowState::Rest => row,
    }
}

pub(crate) fn shell(variant: ListRowVariant) -> El {
    let shell = row()
        .w_full()
        .gap(Space::X12)
        .px(Space::X10)
        .radius(corner(Radius::ROW));
    match variant {
        ListRowVariant::Regular => shell.min_h(row_height(Size::ROW)).items_center(),
        ListRowVariant::Tall => shell
            .min_h(row_height(Size::ROW_TALL))
            .py(row_height(2.0 * Space::X8) / 2.0)
            .items_start(),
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

    fn fixture(_: &Palette, _: &mut Cx<Palette>) -> El {
        let p = theme::palette(false);
        col().w_full().child(
            list_row(
                [
                    el().key("first").size(10.0, 10.0),
                    el().key("second").size(10.0, 10.0),
                ],
                ListRowVariant::Regular,
                ListRowState::Selected,
                p,
            )
            .key("row"),
        )
    }

    #[test]
    fn list_row_geometry_reads_tokens() {
        let p = theme::palette(false);
        let mut rt = Runtime::with_text(p, fixture, (320.0, 100.0), Env::default(), text_system());
        rt.frame(0.0);
        let row = rt.presented("row").expect("row").0;
        let first = rt.presented("first").expect("first").0;
        let second = rt.presented("second").expect("second").0;
        assert_eq!(row[3], Size::ROW);
        assert_eq!(first[0] - row[0], Space::X10);
        assert_eq!(second[0] - first[0] - first[2], Space::X12);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("row"))
            .expect("row element");
        assert_eq!(element.radius, Radius::ROW);
        assert_eq!(element.fill, p.sel);
    }

    #[test]
    fn tall_list_row_uses_the_tall_token() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            col().child(
                list_row(
                    [el().key("tall-child").size(10.0, 28.0)],
                    ListRowVariant::Tall,
                    ListRowState::Rest,
                    *p,
                )
                .key("tall-row"),
            )
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 100.0), Env::default(), text_system());
        rt.frame(0.0);
        let row = rt.presented("tall-row").expect("tall row").0;
        let child = rt.presented("tall-child").expect("tall child").0;
        assert_eq!(row[3], Size::ROW_TALL);
        assert_eq!(child[1] - row[1], Space::X8);
    }

    #[test]
    fn wrapped_list_row_grows_past_the_row_token() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            col().child(
                list_row(
                    [col()
                        .child(el().size(10.0, 14.0))
                        .child(el().size(10.0, 14.0))
                        .child(el().size(10.0, 14.0))],
                    ListRowVariant::Regular,
                    ListRowState::Rest,
                    *p,
                )
                .key("wrapped-row"),
            )
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 100.0), Env::default(), text_system());
        rt.frame(0.0);
        let row = rt.presented("wrapped-row").expect("wrapped row").0;
        assert!(row[3] > Size::ROW);
    }

    #[test]
    fn a_two_line_tall_row_follows_row_height() {
        use crate::ui::kit::tokens::set_shape_prefs;
        use sidenote::core::{DEFAULT_CORNERS, RowHeight};

        for (choice, height) in [
            (RowHeight::Compact, 48.0),
            (RowHeight::Normal, 52.0),
            (RowHeight::Roomy, 58.0),
        ] {
            set_shape_prefs(DEFAULT_CORNERS, choice);
            let p = theme::palette(false);
            let view = |p: &Palette, _: &mut Cx<Palette>| {
                col().child(
                    list_row(
                        [el().size(10.0, 36.0)],
                        ListRowVariant::Tall,
                        ListRowState::Rest,
                        *p,
                    )
                    .key("two-line-row"),
                )
            };
            let mut rt = Runtime::with_text(p, view, (320.0, 100.0), Env::default(), text_system());
            rt.frame(0.0);
            let row = rt.presented("two-line-row").expect("row").0;
            assert_eq!(row[3], height, "{choice:?}");
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}
