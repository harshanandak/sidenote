//! The locked sheet primitive: a bottom sheet and its centred dialog form.
use super::tokens::{Elevation, Radius, Size, Space, corner};
use crate::ui::theme::Palette;
use rune::{El, col};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SheetVariant {
    Sheet,
    Dialog,
}

pub fn sheet(children: impl IntoIterator<Item = El>, variant: SheetVariant, p: Palette) -> El {
    match variant {
        SheetVariant::Sheet => {
            let mut sheet = col()
                .w_full()
                .pt(Space::X8)
                .px(Space::X18)
                .radius(corner(Radius::SHEET))
                .clip_rounded(corner(Radius::SHEET))
                .fill(p.raised);
            for shadow in Elevation::float_up(p.line, p.shadow) {
                sheet = sheet.box_shadow(shadow);
            }
            sheet.children(children)
        }
        SheetVariant::Dialog => {
            let mut dialog = col()
                .w(Size::DIALOG_W)
                .pt(Space::X18)
                .px(Space::X18)
                .pb(Space::X14)
                .radius(corner(Radius::SHEET))
                .clip_rounded(corner(Radius::SHEET))
                .fill(p.raised);
            for shadow in Elevation::float(p.line, p.shadow) {
                dialog = dialog.box_shadow(shadow);
            }
            dialog.children(children)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, el, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn sheet_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col()
                .child(
                    sheet(
                        [el().key("sheet-content").size(10.0, 10.0)],
                        SheetVariant::Sheet,
                        p,
                    )
                    .key("sheet"),
                )
                .child(
                    sheet(
                        [el().key("dialog-content").size(10.0, 10.0)],
                        SheetVariant::Dialog,
                        p,
                    )
                    .key("dialog"),
                )
        };
        let mut rt = Runtime::with_text(p, view, (420.0, 240.0), Env::default(), text_system());
        rt.frame(0.0);
        let sheet_rect = rt.presented("sheet").expect("sheet").0;
        let content = rt.presented("sheet-content").expect("content").0;
        assert_eq!(
            (content[0] - sheet_rect[0], content[1] - sheet_rect[1]),
            (Space::X18, Space::X8)
        );
        let dialog_rect = rt.presented("dialog").expect("dialog").0;
        assert_eq!(dialog_rect[2], Size::DIALOG_W);
        let dcontent = rt.presented("dialog-content").expect("dialog content").0;
        assert_eq!(
            (dcontent[0] - dialog_rect[0], dcontent[1] - dialog_rect[1]),
            (Space::X18, Space::X18)
        );
        for key in ["sheet", "dialog"] {
            let element = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .expect(key);
            assert_eq!(element.radius, Radius::SHEET, "{key}");
        }
    }
}
