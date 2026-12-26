//! The locked card primitive.
use super::tokens::{Elevation, Radius, Space, corner};
use crate::ui::theme::Palette;
use rune::{El, col};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardVariant {
    Regular,
    Compact,
}

pub fn card(children: impl IntoIterator<Item = El>, variant: CardVariant, p: Palette) -> El {
    let (py, px) = match variant {
        CardVariant::Regular => (Space::X14, Space::X16),
        CardVariant::Compact => (Space::X11, Space::X14),
    };
    surface(p).px(px).py(py).children(children)
}

pub(crate) fn surface(p: Palette) -> El {
    let mut surface = col()
        .w_full()
        .min_w(0.0)
        .radius(corner(Radius::CARD))
        .clip_rounded(corner(Radius::CARD))
        .fill(p.card);
    for shadow in Elevation::card(p.line, p.shadow) {
        surface = surface.box_shadow(shadow);
    }
    surface
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, el, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    fn fixture(_: &Palette, _: &mut Cx<Palette>) -> El {
        let p = theme::palette(false);
        col()
            .child(
                card(
                    [el().key("regular-content").size(10.0, 10.0)],
                    CardVariant::Regular,
                    p,
                )
                .key("regular-card"),
            )
            .child(
                card(
                    [el().key("compact-content").size(10.0, 10.0)],
                    CardVariant::Compact,
                    p,
                )
                .key("compact-card"),
            )
    }

    #[test]
    fn card_geometry_reads_tokens() {
        let p = theme::palette(false);
        let mut rt = Runtime::with_text(p, fixture, (320.0, 220.0), Env::default(), text_system());
        rt.frame(0.0);
        let rect = |key| rt.presented(key).expect(key).0;
        for (card_key, content_key, px, py) in [
            ("regular-card", "regular-content", Space::X16, Space::X14),
            ("compact-card", "compact-content", Space::X14, Space::X11),
        ] {
            let card = rect(card_key);
            let content = rect(content_key);
            assert_eq!((content[0] - card[0], content[1] - card[1]), (px, py));
            let element = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(card_key))
                .expect(card_key);
            assert_eq!(element.radius, Radius::CARD);
        }
    }
}
