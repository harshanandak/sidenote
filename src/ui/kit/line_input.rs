//! Paste for one-line fields that hold a name, a title or search text.
use crate::ui::State;
use rune::TextEdit;
use rune_kit::TextInput;

/// The characters Rune drops from a one-line field.
fn line_break(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Pasted text on one line: each run of line breaks, with the spaces around it, becomes one
/// space, and breaks at either end add nothing.
fn on_one_line(pasted: &str) -> String {
    let mut line = String::with_capacity(pasted.len());
    for part in pasted.split(line_break).filter(|p| !p.trim().is_empty()) {
        if line.is_empty() {
            line.push_str(part);
        } else {
            line.truncate(line.trim_end().len());
            line.push(' ');
            line.push_str(part.trim_start());
        }
    }
    line
}

pub trait LineInput {
    /// `on_edit` for a name, title or search field: pasted line breaks become spaces, where
    /// Rune would join the words. Rune still runs the field's `on_change` after the paste.
    fn on_line_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static;
}

impl LineInput for TextInput {
    fn on_line_edit<F>(self, reach: F) -> Self
    where
        F: Fn(&mut State) -> &mut TextEdit + Copy + 'static,
    {
        self.on_edit(move |s: &mut State| reach(s)).on_input_paste(
            move |s: &mut State, content, _| {
                if !content.text().contains(line_break) {
                    return false;
                }
                reach(s).paste(&on_one_line(content.text()));
                true
            },
        )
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
}
