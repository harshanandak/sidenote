//! The locked live pill shell: the recording timer pill's chip ground. Callers
//! lay out the logo button, timer and actions inside it.
use super::tokens::{Radius, Size};
use crate::ui::theme::Palette;
use rune::{El, row};

pub fn live_pill(children: impl IntoIterator<Item = El>, p: Palette) -> El {
    row()
        .h(Size::LIVE_PILL)
        .radius(Radius::LIVE_PILL)
        .fill(p.chip)
        .items_center()
        .children(children)
}

/// The recording capsule beside the Ask bar: the live pill at the Ask pill's
/// height and radius, so the two share one baseline and one top edge.
pub fn live_capsule(children: impl IntoIterator<Item = El>, p: Palette) -> El {
    row()
        .h(Size::ASK)
        .radius(Radius::ASK)
        .fill(p.chip)
        .items_center()
        .children(children)
}

/// The next-step pill above the Ask bar: Generate or Update notes.
pub fn next_step_pill(children: impl IntoIterator<Item = El>, p: Palette) -> El {
    row()
        .h(Size::NEXT_STEP)
        .radius(Radius::NEXT_STEP)
        .fill(p.chip)
        .items_center()
        .children(children)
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
    fn live_pill_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().child(live_pill([el().key("timer").size(44.0, 16.0)], p).key("live-pill"))
        };
        let mut rt = Runtime::with_text(p, view, (200.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        let rect = rt.presented("live-pill").expect("live pill").0;
        assert_eq!(rect[3], Size::LIVE_PILL);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("live-pill"))
            .expect("live pill");
        assert_eq!(element.radius, Radius::LIVE_PILL);
        assert_eq!(element.fill, p.chip);
    }

    #[test]
    fn next_step_pill_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().child(next_step_pill([el().key("label").size(44.0, 16.0)], p).key("next-step"))
        };
        let mut rt = Runtime::with_text(p, view, (200.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        assert_eq!(
            rt.presented("next-step").expect("next step").0[3],
            Size::NEXT_STEP
        );
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("next-step"))
            .expect("next step");
        assert_eq!(element.radius, Radius::NEXT_STEP);
        assert_eq!(element.fill, p.chip);
    }

    #[test]
    fn live_capsule_matches_the_ask_pill() {
        let p = theme::palette(true);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col().child(live_capsule([el().key("timer").size(44.0, 16.0)], p).key("capsule"))
        };
        let mut rt = Runtime::with_text(p, view, (200.0, 80.0), Env::default(), text_system());
        rt.frame(0.0);
        assert_eq!(rt.presented("capsule").expect("capsule").0[3], Size::ASK);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("capsule"))
            .expect("capsule");
        assert_eq!(element.radius, Radius::ASK);
        assert_eq!(element.fill, p.chip);
    }
}
