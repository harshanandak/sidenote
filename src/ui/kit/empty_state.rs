//! The locked empty-state primitive.
use super::tokens::Space;
use crate::ui::roles;
use crate::ui::theme::Palette;
use rune::{El, IntoTextStr, TextStyle, col, text};

pub fn empty_state(
    title: impl IntoTextStr,
    body: impl IntoTextStr,
    action: Option<El>,
    p: Palette,
) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .items_start()
        .py(Space::X26)
        .gap(Space::X6)
        .child(
            text(title)
                .font(roles::text_style(TextStyle::new(14.0, 600.0).lh(20.0)))
                .color(p.ink)
                .wrap_anywhere()
                .w_full(),
        )
        .child(
            text(body)
                .font(roles::text_style(TextStyle::new(12.5, 400.0).lh(19.0)))
                .color(p.soft)
                .wrap_anywhere()
                .w_full(),
        )
        .children(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    fn fixture(_: &Palette, _: &mut Cx<Palette>) -> El {
        empty_state(
            "No meetings yet",
            "Summaries will appear here.",
            None,
            theme::palette(false),
        )
    }

    #[test]
    fn empty_state_geometry_reads_tokens() {
        let p = theme::palette(false);
        let mut rt = Runtime::with_text(p, fixture, (360.0, 180.0), Env::default(), text_system());
        rt.frame(0.0);
        let elements = rt.elements();
        let rect = |text| {
            elements
                .iter()
                .find(|el| el.text.as_deref() == Some(text))
                .expect(text)
                .rect
        };
        let title = rect("No meetings yet");
        let body = rect("Summaries will appear here.");
        assert_eq!((title[1], title[3]), (Space::X26, 20.0));
        assert_eq!(body[1] - title[1] - title[3], Space::X6);
        assert_eq!(body[3], 19.0);
    }
}
