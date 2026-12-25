//! The locked Ask pill shell and its plain text field. The picker and send wiring stay with
//! the bar that uses it; this primitive owns the pill geometry and its focus ring.
use super::{
    line_input::LineInput,
    tokens::{Elevation, Radius, Size, Space},
};
use crate::ui::{State, roles, theme::Palette};
use rune::{El, TextEdit, TextStyle, Tx, row};
use rune_kit::{Kit, TextInput};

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

/// The pill's one-line field, as high as the buttons beside it. Enter runs `submit`.
pub fn ask_pill_field(
    edit: &TextEdit,
    (key, label): (&str, &str),
    height: f32,
    on_edit: fn(&mut State) -> &mut TextEdit,
    submit: fn(&mut State, &mut Tx),
    k: &Kit,
) -> El {
    TextInput::new(edit)
        .plain()
        .placeholder(label)
        .label(label)
        .height(height)
        .text_style(roles::control_style(TextStyle::new(13.5, 400.0).lh(20.0)))
        .on_line_edit(on_edit)
        .on_submit(submit)
        .build(k)
        .key(key)
        .grow(1.0)
        .min_w(Space::X0)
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
