//! The locked toast primitive: ink ground, light text, underline action.
use super::tokens::{Elevation, Radius, Space, corner};
use crate::ui::roles;
use crate::ui::theme::Palette;
use rune::{El, IntoTextStr, TextStyle, row, text};

pub fn toast(message: impl IntoTextStr, mark: Option<El>, action: Option<El>, p: Palette) -> El {
    let mut toast = row()
        .pl(Space::X16)
        .pr(Space::X12)
        .py(Space::X9)
        .gap(Space::X16)
        .items_center()
        .radius(corner(Radius::TOAST))
        .fill(p.ink)
        .box_shadow(Elevation::float_drop(p.shadow))
        .children(mark)
        .child(
            text(message)
                .font(roles::text_style(TextStyle::new(12.5, 500.0).lh(18.0)))
                .color(p.bg),
        );
    if let Some(action) = action {
        toast = toast.child(action);
    }
    toast
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn toast_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().child(toast("Copied", None, None, p).key("toast"))
        };
        let mut rt = Runtime::with_text(p, view, (320.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("toast"))
            .expect("toast");
        assert_eq!(element.radius, Radius::TOAST);
        assert_eq!(element.fill, p.ink);
        let text_el = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("Copied"))
            .expect("message");
        assert_eq!(text_el.rect[0] - element.rect[0], Space::X16);
    }
}
