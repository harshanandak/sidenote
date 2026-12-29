//! The locked modal: a scrim with the centred dialog sheet, and the text field used inside it.
use super::{
    line_input::LineInput,
    motion,
    sheet::{SheetVariant, sheet},
    tokens::{Elevation, Radius, Size, Space, corner},
};
use crate::ui::{State, theme::Palette};
use rune::{El, TextEdit, Tx, col};
use rune_kit::{Kit, TextInput};

/// `key` names the dialog. Closing gives focus back to the element keyed `trigger`.
pub fn dialog(
    (key, label, trigger): (&str, &str, &str),
    children: impl IntoIterator<Item = El>,
    close: fn(&mut State),
    p: Palette,
    layer: &mut Vec<El>,
) {
    let edge = Some(Space::X0);
    layer.push(
        rune_kit::scrim(format!("{key}-scrim"), close)
            .fill(p.scrim)
            .transition(motion::scrim()),
    );
    layer.push(
        col()
            .key(format!("{key}-overlay"))
            .pin(edge, edge, edge, edge)
            .px(Space::X16)
            .items_center()
            .justify_center()
            .transition(motion::dialog())
            .child(
                sheet(children, SheetVariant::Dialog, p)
                    .key(key)
                    .role("dialog")
                    .label(label)
                    .gap(Space::X12)
                    .focus_group()
                    .focus_return(trigger)
                    .modal(true, close),
            ),
    );
}

/// A full-width field for a name, title, search or short text. Enter runs `submit`.
pub fn dialog_field(
    edit: &TextEdit,
    (key, label): (&str, &str),
    on_edit: fn(&mut State) -> &mut TextEdit,
    submit: fn(&mut State, &mut Tx),
    k: &Kit,
    p: Palette,
) -> El {
    dialog_field_with(edit, (key, label), on_edit, submit, k, p, |input| input)
}

/// A [`dialog_field`] with more handlers. Add key and change handlers in `with`: the finished
/// field is a box around the editor, and Rune drops input handlers set on the box.
pub fn dialog_field_with(
    edit: &TextEdit,
    (key, label): (&str, &str),
    on_edit: fn(&mut State) -> &mut TextEdit,
    submit: fn(&mut State, &mut Tx),
    k: &Kit,
    p: Palette,
    with: impl FnOnce(TextInput) -> TextInput,
) -> El {
    let input = TextInput::new(edit)
        .plain()
        .placeholder(label)
        .label(label)
        .height(Size::ROW)
        .on_line_edit(on_edit)
        .on_submit(submit);
    field_frame(with(input).build(k).key(key).w_full(), edit, p)
}

pub(crate) fn field_frame(input: El, edit: &TextEdit, p: Palette) -> El {
    input
        .border(
            Elevation::RING_SPREAD,
            if edit.focused { p.accent } else { p.field_line },
        )
        .radius(corner(Radius::ROW))
        .fill(p.bg)
}

pub(crate) fn scroll_fields(form: El, p: Palette) -> El {
    use rune_kit::{ScrollBar, ScrollBarStyle};
    form.scroll_bar_styled(ScrollBarStyle::native(p.soft, p.ink).always_visible())
}
