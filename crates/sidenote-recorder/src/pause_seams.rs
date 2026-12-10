//! Re-decodes only the seam around a chunk's question mark.
//!
//! Adapted from Hex `src/transcription/engine/pause_seams.rs` and the
//! `asks_at_seam` helper in `pause_casing.rs` (MIT, #3724); see ADR 0011.
//!
//! Each pause chunk is punctuated without the words after it, so a clause
//! cut at a pause often gains a `?` that splits one sentence ("whether the
//! backup finished? And then send me the log", #3581). Text alone cannot
//! tell such a mark from a real question, so the audio around that seam
//! is decoded again as one clip: the chunk that asks and the piece after
//! it. Every other chunk keeps its cached transcript, so one real
//! question early in a long recording no longer decodes the whole clip
//! again (#3719). The superseded whole-clip decode (#3582) is not ported.

use std::ops::Range;

/// Closing quotes and brackets that may follow a chunk's final punctuation.
const CLOSERS: &[char] = &[
    '\'', '"', '\u{201d}', '\u{2019}', ')', ']', '}', '\u{ff09}', '\u{3011}', '\u{300d}',
    '\u{300f}', '\u{300b}', '\u{2014}',
];

/// Whether a chunk ends with a question mark (after any closing quote or
/// bracket). Decoded without the words after it, a clause that only sounds
/// complete on its own ("whether the backup finished") often gains one, and
/// text alone cannot tell it from a real question, so the seam's audio is
/// decoded again as one clip instead of joining at it.
pub fn asks_at_seam(piece: &str) -> bool {
    piece
        .trim_end()
        .trim_end_matches(CLOSERS)
        .ends_with(['?', '\u{ff1f}'])
}

/// The runs of pieces to decode again as one clip each, as index ranges over
/// `texts` followed by the decoded tail when `tail_follows`. A run starts at a
/// piece that ends in a question mark and has a piece after it, and ends at
/// the first following piece that does not; the last piece may end in a real
/// question and never starts a run.
pub fn seam_windows(texts: &[String], tail_follows: bool) -> Vec<Range<usize>> {
    let pieces = texts.len() + usize::from(tail_follows);
    let asks = |index: usize| {
        index + 1 < pieces && texts.get(index).is_some_and(|text| asks_at_seam(text))
    };
    let mut windows = Vec::new();
    let mut index = 0;
    while index < texts.len() {
        if !asks(index) {
            index += 1;
            continue;
        }
        let mut last = index + 1;
        while asks(last) {
            last += 1;
        }
        windows.push(index..last + 1);
        index = last + 1;
    }
    windows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| text.to_string()).collect()
    }

    #[test]
    fn a_question_mark_at_a_seam_is_flagged() {
        for piece in [
            "Can you check whether the backup finished?",
            "make exports faster?",
            "he asked \"why?\"",
            "\u{597d}\u{5417}\u{ff1f}",
            "is it done? ",
        ] {
            assert!(asks_at_seam(piece), "{piece:?} ends in a question mark");
        }
        for piece in ["I tried it last night.", "what? no", "send it to", "wow!"] {
            assert!(!asks_at_seam(piece), "{piece:?} does not");
        }
    }

    #[test]
    fn only_the_seam_after_a_question_mark_is_decoded_again() {
        let asked = pieces(&["Can you check whether the backup finished?"]);
        // The question and the tail after it decode as one clip.
        assert_eq!(seam_windows(&asked, true), vec![0..2]);
        // The recording's own last piece may end in a real question.
        assert!(seam_windows(&asked, false).is_empty());

        // An early question leaves every later chunk cached.
        let early = pieces(&["Did it work?", "Then send the log.", "And close it."]);
        assert_eq!(seam_windows(&early, true), vec![0..2]);
        assert_eq!(seam_windows(&early, false), vec![0..2]);

        let middle = pieces(&["make exports faster?", "for files like this."]);
        assert_eq!(seam_windows(&middle, false), vec![0..2]);

        // Consecutive questions merge into one run; separate ones stay apart.
        let chained = pieces(&["One?", "Two?", "three.", "Four.", "Five？", "six."]);
        assert_eq!(seam_windows(&chained, false), vec![0..3, 4..6]);
        let to_tail = pieces(&["One.", "Two?", "Three?"]);
        assert_eq!(seam_windows(&to_tail, true), vec![1..4]);
        assert_eq!(seam_windows(&to_tail, false), vec![1..3]);

        let plain = pieces(&["we should probably do", "onboarding audits."]);
        assert!(seam_windows(&plain, true).is_empty());
        assert!(seam_windows(&[], true).is_empty());
    }
}
