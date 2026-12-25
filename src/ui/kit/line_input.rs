//! Paste for one-line fields that hold a name, title, search text or comma-separated list.
use crate::ui::State;
use rune::TextEdit;
use rune_kit::TextInput;

/// The characters Rune drops from a one-line field.
fn line_break(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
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

fn on_pasted_edit<F>(input: TextInput, reach: F, format: fn(&str) -> String) -> TextInput
where
    F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
{
    input
        .on_edit(reach)
        .on_input_paste(move |s: &mut State, content, _| {
            if !content.text().contains(line_break) {
                return false;
            }
            reach(s).paste(&format(content.text()));
            true
        })
}

pub trait LineInput {
    /// `on_edit` for a name, title or search field: pasted line breaks become spaces, where
    /// Rune would join the words. Rune still runs the field's `on_change` after the paste.
    fn on_line_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static;

    /// `on_edit` for a comma-separated list field: pasted line breaks become `", "`.
    fn on_list_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static;
}

impl LineInput for TextInput {
    fn on_line_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
    {
        on_pasted_edit(self, reach, on_one_line)
    }

    fn on_list_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
    {
        on_pasted_edit(self, reach, on_list_line)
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
}
