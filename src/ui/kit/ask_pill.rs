//! The locked Ask pill shell. The field, picker and send wiring stay with the
//! Ask bar; this primitive owns the pill geometry and its focus ring.
use super::tokens::{Elevation, Radius, Size, Space};
use crate::ui::theme::Palette;
use rune::{El, row};

pub fn ask_pill(children: impl IntoIterator<Item = El>, focused: bool, p: Palette) -> El {
    let mut pill = row()
        .w_full()
        .h(Size::ASK)
        .pl(Space::X18)
        .pr(Space::X8)
        .gap(Space::X6)
        .items_center()
        .radius(Radius::ASK)
        .fill(p.card);
    if focused {
        for shadow in Elevation::float(p.accent, p.shadow) {
            pill = pill.box_shadow(shadow);
        }
    } else {
        for shadow in Elevation::card(p.line, p.shadow) {
            pill = pill.box_shadow(shadow);
        }
    }
    pill.children(children)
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
    fn ask_pill_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col()
                .child(ask_pill([el().key("prompt").size(120.0, 20.0)], false, p).key("pill"))
                .child(
                    ask_pill([el().key("prompt-focused").size(120.0, 20.0)], true, p)
                        .key("pill-focused"),
                )
        };
        let mut rt = Runtime::with_text(p, view, (420.0, 160.0), Env::default(), text_system());
        rt.frame(0.0);
        let pill = rt.presented("pill").expect("pill").0;
        assert_eq!(pill[3], Size::ASK);
        let prompt = rt.presented("prompt").expect("prompt").0;
        assert_eq!(prompt[0] - pill[0], Space::X18);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("pill"))
            .expect("pill");
        assert_eq!(element.radius, Radius::ASK);
        assert_eq!(element.fill, p.card);
    }
}
