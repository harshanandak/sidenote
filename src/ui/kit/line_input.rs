//! Paste for one-line fields that hold a name, title, search text or comma-separated list.
use crate::ui::State;
use rune::{El, Key, KeyEvent, TextEdit};
use rune_kit::TextInput;

/// Line-break characters turned into separators in one-line and list fields.
pub(crate) fn line_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{000b}' | '\u{000c}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

/// Whether a key press would start a new line in a field that holds one paragraph: Return with
/// Shift or Alt, or a line-break character typed as text. Plain Return is left to the editor.
/// Use it from `on_key_preview`, which runs before the editor, so the key never reaches it.
pub(crate) fn starts_new_line(ev: &KeyEvent) -> bool {
    match &ev.key {
        Key::Enter => ev.mods.shift || ev.mods.alt,
        Key::Text(text) => text.contains(line_break),
        _ => false,
    }
}

/// Pasted text on one line: each run of line breaks, with the spaces around it, becomes `sep`,
/// and breaks at either end add nothing. When `sep` starts with a comma, a line already ending in
/// one is not given a second.
fn join_lines(pasted: &str, sep: &str) -> String {
    let mut line = String::with_capacity(pasted.len());
    for part in pasted.split(line_break).filter(|p| !p.trim().is_empty()) {
        if line.is_empty() {
            line.push_str(part);
        } else {
            line.truncate(line.trim_end().len());
            if sep.starts_with(',') && line.ends_with(',') {
                line.push(' ');
            } else {
                line.push_str(sep);
            }
            line.push_str(part.trim_start());
        }
    }
    line
}

fn on_one_line(pasted: &str) -> String {
    join_lines(pasted, " ")
}

fn on_list_line(pasted: &str) -> String {
    join_lines(pasted, ", ")
}

/// Formats a line-break paste for insertion at `range` in a comma-separated list, separating it
/// from any adjacent entry without doubling commas or adding them at the field's ends.
fn list_paste_text(existing: &str, (start, end): (usize, usize), pasted: &str) -> String {
    let joined = on_list_line(pasted);
    let (lo, hi) = (start.min(end), start.max(end));
    let start = existing.floor_char_boundary(lo);
    let end = existing.floor_char_boundary(hi);
    let before = &existing[..start];
    let after = &existing[end..];
    let before_trimmed = before.trim_end();
    let after_trimmed = after.trim_start();
    let comma_before = before_trimmed.ends_with(',');
    let comma_after = after_trimmed.starts_with(',');
    let eq_before = before_trimmed.ends_with('=');
    let eq_after = after_trimmed.starts_with('=');
    let space_before = before.len() != before_trimmed.len();
    let space_after = after.len() != after_trimmed.len();
    let mut body = joined.trim();
    if comma_before {
        body = body.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    }
    if comma_after {
        body = body.trim_end_matches(|c: char| c == ',' || c.is_whitespace());
    }
    if body.is_empty() {
        return String::new();
    }
    let prefix = if before_trimmed.is_empty()
        || ((comma_before || eq_before) && space_before)
        || (!comma_before && body.starts_with(','))
    {
        ""
    } else if comma_before || eq_before {
        " "
    } else {
        ", "
    };
    let suffix = if after_trimmed.is_empty()
        || comma_after
        || (eq_after && space_after)
        || (body.ends_with(',') && space_after)
    {
        ""
    } else if eq_after || body.ends_with(',') {
        " "
    } else if space_after {
        ","
    } else {
        ", "
    };
    format!("{prefix}{body}{suffix}")
}

fn paste_one_line(edit: &mut TextEdit, pasted: &str) -> bool {
    if !pasted.contains(line_break) {
        return false;
    }
    edit.paste(&on_one_line(pasted));
    true
}

fn paste_list(edit: &mut TextEdit, pasted: &str) -> bool {
    if !pasted.contains(line_break) {
        return false;
    }
    let formatted = list_paste_text(&edit.text, edit.range(), pasted);
    edit.paste(&formatted);
    true
}

fn on_pasted_edit<F>(
    input: TextInput,
    reach: F,
    paste: fn(&mut TextEdit, &str) -> bool,
) -> TextInput
where
    F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
{
    input
        .on_edit(reach)
        .on_input_paste(move |s: &mut State, content, _| paste(reach(s), content.text()))
}

pub trait LineInput {
    /// `on_edit` for a name, title or search field: pasted line breaks become spaces, where
    /// Rune would join the words. Rune still runs the field's `on_change` after the paste.
    fn on_line_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static;

    /// `on_edit` for a comma-separated list field: pasted line breaks become `", "` and separate
    /// pasted entries from adjacent text around the caret or selection.
    fn on_list_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static;
}

impl LineInput for TextInput {
    fn on_line_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
    {
        on_pasted_edit(self, reach, paste_one_line)
    }

    fn on_list_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
    {
        on_pasted_edit(self, reach, paste_list)
    }
}

impl LineInput for El {
    fn on_line_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
    {
        self.on_edit(reach)
            .on_input_paste(move |s: &mut State, content, _| {
                paste_one_line(reach(s), content.text())
            })
    }

    fn on_list_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
    {
        self.on_edit(reach)
            .on_input_paste(move |s: &mut State, content, _| paste_list(reach(s), content.text()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_breaks_become_single_spaces_and_none_at_the_ends() {
        for (pasted, line) in [
            ("Call\nthe\r\nsupplier", "Call the supplier"),
            ("\r\n\nCall\n\r\n \n\u{2028}the  big\n", "Call the  big"),
            ("Call \n  the\n", "Call the"),
            (" the\nsupplier ", " the supplier "),
            ("\n\r\n", ""),
        ] {
            assert_eq!(on_one_line(pasted), line, "{pasted:?}");
        }
    }

    #[test]
    fn one_paragraph_field_keeps_out_shift_return_and_typed_breaks_but_not_plain_return() {
        use rune::Mods;
        let press = |key: Key, mods: Mods| KeyEvent { key, mods };
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let alt = Mods {
            alt: true,
            ..Mods::default()
        };
        assert!(starts_new_line(&press(Key::Enter, shift)));
        assert!(starts_new_line(&press(Key::Enter, alt)));
        assert!(starts_new_line(&press(
            Key::Text("\n".into()),
            Mods::default()
        )));
        assert!(starts_new_line(&press(
            Key::Text("\r\n".into()),
            Mods::default()
        )));
        assert!(!starts_new_line(&press(Key::Enter, Mods::default())));
        assert!(!starts_new_line(&press(
            Key::Text("a".into()),
            Mods::default()
        )));
        assert!(!starts_new_line(&press(Key::Escape, shift)));
    }

    #[test]
    fn pasted_breaks_in_one_paragraph_field_become_one_space() {
        let mut edit = TextEdit::new("Call");
        assert!(paste_one_line(&mut edit, " the\n\nsupplier\r\n"));
        assert_eq!(edit.text, "Call the supplier");
        assert!(!paste_one_line(&mut edit, " plain text"));
        assert_eq!(edit.text, "Call the supplier");
    }

    #[test]
    fn pasted_list_breaks_become_commas_without_doubling() {
        for (pasted, line) in [
            (
                "northwind.example\ncontoso.example",
                "northwind.example, contoso.example",
            ),
            (
                "northwind.example\r\ncontoso.example",
                "northwind.example, contoso.example",
            ),
            (
                "\r\n\nnorthwind.example\n\r\n \n\u{2028}contoso.example\n",
                "northwind.example, contoso.example",
            ),
            ("Northwind\nNW Trading\r\nNWT", "Northwind, NW Trading, NWT"),
            (
                "northwind.example,\ncontoso.example",
                "northwind.example, contoso.example",
            ),
            (
                "northwind.example, \r\n  contoso.example\n",
                "northwind.example, contoso.example",
            ),
            ("northwind.example\n", "northwind.example"),
            ("\n\r\n", ""),
        ] {
            assert_eq!(on_list_line(pasted), line, "{pasted:?}");
        }
    }

    #[test]
    fn two_list_pastes_in_a_row_stay_separate() {
        for newline in ["\n", "\r\n", "\u{2028}"] {
            let mut edit = TextEdit::default();
            assert!(paste_list(
                &mut edit,
                &format!("northwind.example{newline}")
            ));
            assert_eq!(edit.text, "northwind.example");
            assert!(paste_list(&mut edit, &format!("contoso.example{newline}")));
            assert_eq!(edit.text, "northwind.example, contoso.example");
            assert!(paste_list(
                &mut edit,
                &format!("fabrikam.example{newline}tailspin.example")
            ));
            assert_eq!(
                edit.text,
                "northwind.example, contoso.example, fabrikam.example, tailspin.example"
            );
        }
    }

    #[test]
    fn list_paste_respects_caret_selection_and_existing_commas() {
        let mut after = TextEdit::new("northwind.example");
        assert!(paste_list(&mut after, "contoso.example\n"));
        assert_eq!(after.text, "northwind.example, contoso.example");

        let mut before = TextEdit::new("northwind.example");
        before.set_caret(0);
        assert!(paste_list(&mut before, "contoso.example\r\n"));
        assert_eq!(before.text, "contoso.example, northwind.example");

        for (existing, at) in [
            (
                "northwind.example, contoso.example",
                "northwind.example".len(),
            ),
            (
                "northwind.example, contoso.example",
                "northwind.example,".len(),
            ),
            (
                "northwind.example, contoso.example",
                "northwind.example, ".len(),
            ),
            (
                "northwind.example,contoso.example",
                "northwind.example,".len(),
            ),
        ] {
            let mut between = TextEdit::new(existing);
            between.set_caret(at);
            assert!(paste_list(&mut between, "fabrikam.example\u{2028}"));
            assert_eq!(
                between.text, "northwind.example, fabrikam.example, contoso.example",
                "{existing:?} @ {at}"
            );
        }

        for (existing, at, want) in [
            (
                "northwind.example,",
                "northwind.example,".len(),
                "northwind.example, contoso.example",
            ),
            (
                "northwind.example, ",
                "northwind.example, ".len(),
                "northwind.example, contoso.example",
            ),
            (
                "northwind.example , ",
                "northwind.example , ".len(),
                "northwind.example , contoso.example",
            ),
            (", contoso.example", 0, "northwind.example, contoso.example"),
            (
                " , contoso.example",
                0,
                "northwind.example , contoso.example",
            ),
        ] {
            let mut edit = TextEdit::new(existing);
            edit.set_caret(at);
            let pasted = if at == 0 {
                "northwind.example\n"
            } else {
                "contoso.example\n"
            };
            assert!(paste_list(&mut edit, pasted));
            assert_eq!(edit.text, want, "{existing:?} @ {at}");
        }

        let mut replace_all = TextEdit::new("northwind.example");
        replace_all.set_selection(0, replace_all.text.len());
        assert!(paste_list(&mut replace_all, "contoso.example\n"));
        assert_eq!(replace_all.text, "contoso.example");

        let mut replace_middle =
            TextEdit::new("northwind.example, contoso.example, tailspin.example");
        let start = replace_middle.text.find("contoso.example").unwrap();
        let end = start + "contoso.example".len();
        replace_middle.set_selection(end, start);
        assert!(paste_list(&mut replace_middle, "fabrikam.example\n"));
        assert_eq!(
            replace_middle.text,
            "northwind.example, fabrikam.example, tailspin.example"
        );

        let mut replace_leading = TextEdit::new("northwind.example, contoso.example");
        replace_leading.set_selection(0, "northwind.example, ".len());
        assert!(paste_list(&mut replace_leading, "fabrikam.example\n"));
        assert_eq!(replace_leading.text, "fabrikam.example, contoso.example");

        let mut replace_trailing = TextEdit::new("northwind.example, contoso.example");
        replace_trailing.set_selection("northwind.example".len(), replace_trailing.text.len());
        assert!(paste_list(&mut replace_trailing, "fabrikam.example\n"));
        assert_eq!(replace_trailing.text, "northwind.example, fabrikam.example");

        let mut middle = TextEdit::new("northwind.example");
        middle.set_caret("north".len());
        assert!(paste_list(&mut middle, "contoso.example\n"));
        assert_eq!(middle.text, "north, contoso.example, wind.example");

        let mut blank = TextEdit::new("northwind.example");
        assert!(paste_list(&mut blank, "\n\r\n"));
        assert_eq!(blank.text, "northwind.example");
    }

    #[test]
    fn list_paste_handles_non_ascii_and_no_break_pastes() {
        let mut non_ascii = TextEdit::new("m\u{00fc}ller.example");
        assert!(paste_list(
            &mut non_ascii,
            "b\u{00fc}ro.example\u{2028}caf\u{00e9}.example\r\n"
        ));
        assert_eq!(
            non_ascii.text,
            "m\u{00fc}ller.example, b\u{00fc}ro.example, caf\u{00e9}.example"
        );

        let mut selected = TextEdit::new("Caf\u{00e9} Nord, \u{65e5}\u{672c}\u{8a9e}");
        let start = "Caf\u{00e9} Nord, ".len();
        selected.set_selection(start, selected.text.len());
        assert!(paste_list(&mut selected, "B\u{00fc}ro\n"));
        assert_eq!(selected.text, "Caf\u{00e9} Nord, B\u{00fc}ro");

        assert_eq!(
            list_paste_text("\u{65e5}\u{672c}\u{8a9e}", (1, 1), "B\u{00fc}ro\n"),
            "B\u{00fc}ro, "
        );

        let mut plain = TextEdit::new("northwind.example");
        assert!(!paste_list(&mut plain, "contoso.example"));
        assert_eq!(plain.text, "northwind.example");
    }

    #[test]
    fn vertical_tab_form_feed_and_next_line_act_as_breaks_in_one_line_and_list_pastes() {
        for sep in ["\u{000b}", "\u{000c}", "\u{0085}"] {
            assert_eq!(
                on_one_line(&format!("Call{sep}the{sep}supplier")),
                "Call the supplier"
            );
            assert_eq!(on_one_line(&format!(" the{sep}supplier")), " the supplier");
            assert_eq!(on_one_line(&format!("Call{sep}the ")), "Call the ");
            assert_eq!(on_one_line(sep), "");

            let mut single = TextEdit::new("Call");
            assert!(paste_one_line(&mut single, &format!(" the{sep}supplier")));
            assert_eq!(single.text, "Call the supplier");

            assert_eq!(
                on_list_line(&format!("northwind.example{sep}contoso.example")),
                "northwind.example, contoso.example"
            );
            let mut list = TextEdit::new("northwind.example");
            assert!(paste_list(&mut list, &format!("contoso.example{sep}")));
            assert_eq!(list.text, "northwind.example, contoso.example");
        }
    }

    #[test]
    fn list_paste_joins_alias_pairs_around_equals_and_splits_entries() {
        for newline in ["\n", "\r\n", "\u{2028}"] {
            assert_eq!(
                list_paste_text("Sammy =", (7, 7), &format!("Sam Rivera{newline}")),
                " Sam Rivera",
                "after = with {newline:?}"
            );
            assert_eq!(
                list_paste_text("Sammy = ", (8, 8), &format!("Sam Rivera{newline}")),
                "Sam Rivera",
                "after = space with {newline:?}"
            );
            assert_eq!(
                list_paste_text(" = Sam Rivera", (0, 0), &format!("Sammy{newline}")),
                "Sammy",
                "before space = with {newline:?}"
            );
            assert_eq!(
                list_paste_text("= Sam Rivera", (0, 0), &format!("Sammy{newline}")),
                "Sammy ",
                "before = with {newline:?}"
            );

            let mut after_eq = TextEdit::new("Sammy =");
            assert!(paste_list(&mut after_eq, &format!("Sam Rivera{newline}")));
            assert_eq!(after_eq.text, "Sammy = Sam Rivera");

            let mut after_eq_space = TextEdit::new("Sammy = ");
            assert!(paste_list(
                &mut after_eq_space,
                &format!("Sam Rivera{newline}")
            ));
            assert_eq!(after_eq_space.text, "Sammy = Sam Rivera");

            let mut before_space_eq = TextEdit::new(" = Sam Rivera");
            before_space_eq.set_caret(0);
            assert!(paste_list(&mut before_space_eq, &format!("Sammy{newline}")));
            assert_eq!(before_space_eq.text, "Sammy = Sam Rivera");

            let mut before_eq = TextEdit::new("= Sam Rivera");
            before_eq.set_caret(0);
            assert!(paste_list(&mut before_eq, &format!("Sammy{newline}")));
            assert_eq!(before_eq.text, "Sammy = Sam Rivera");

            let mut second_pair_value = TextEdit::new("Sammy = Sam Rivera, Pri = ");
            assert!(paste_list(
                &mut second_pair_value,
                &format!("Priya Shah{newline}")
            ));
            assert_eq!(
                second_pair_value.text,
                "Sammy = Sam Rivera, Pri = Priya Shah"
            );

            let mut second_pair_whole = TextEdit::new("Sammy = Sam Rivera");
            assert!(paste_list(
                &mut second_pair_whole,
                &format!("Pri = Priya Shah{newline}")
            ));
            assert_eq!(
                second_pair_whole.text,
                "Sammy = Sam Rivera, Pri = Priya Shah"
            );

            let mut whole_pairs = TextEdit::default();
            assert!(paste_list(
                &mut whole_pairs,
                &format!("Sammy = Sam Rivera{newline}Pri = Priya Shah{newline}")
            ));
            assert_eq!(whole_pairs.text, "Sammy = Sam Rivera, Pri = Priya Shah");

            let mut several_after_eq = TextEdit::new("Sammy = ");
            assert!(paste_list(
                &mut several_after_eq,
                &format!("Sam Rivera{newline}Priya Shah{newline}")
            ));
            assert_eq!(several_after_eq.text, "Sammy = Sam Rivera, Priya Shah");
        }
    }
}
