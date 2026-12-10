//! Stock phrases a recognizer invents for a near-silent piece with no
//! speech in it, and the drop for them.
//!
//! Adapted from Hex `src/transcription/subtitle_credits.rs` (MIT, #3575);
//! see ADR 0011. Hex drops the subtitle-credit tail of a real transcript
//! too; Sidenote ports only the silence-phrase half here.
//!
//! A breath or room noise left after the last word decodes as "Thank
//! you." or "Okay." Real speech says these too, so they are only dropped
//! as the whole text of a piece the speech detector heard nothing in.

/// Stock phrases Whisper invents for a near-silent clip with no speech in
/// it (#3573): a breath or room noise left after the last pause decodes as
/// "Thank you." or "Okay." With `auto` language the short clip is detected
/// as English even when the speech is not.
const SILENCE_PHRASES: &[&str] = &[
    "Thank you",
    "Thank you very much",
    "Thank you so much",
    "Thank you for watching",
    "Thanks for watching",
    "Thanks",
    "Okay",
    "OK",
    "Bye",
    "Bye bye",
    "You",
];

fn tokens_of(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether `text` is nothing but one of the silence phrases, matched on
/// its letters and digits alone, case-insensitively.
pub fn is_silence_phrase(text: &str) -> bool {
    let tokens = tokens_of(text);
    if tokens.is_empty() {
        return false;
    }
    SILENCE_PHRASES
        .iter()
        .any(|phrase| tokens_of(phrase) == tokens)
}

/// Drops the decode of a piece the detector heard nothing in when it is
/// only a stock phrase (`unheard` is the caller's detector verdict for
/// the same samples), so a breath after the last word no longer appends
/// one. Adapted from Hex `drop_silence_phrase` (MIT, #3575).
pub fn drop_silence_phrase(unheard: bool, text: String) -> String {
    if unheard && is_silence_phrase(&text) {
        String::new()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_phrases_match_only_as_the_whole_text() {
        assert!(is_silence_phrase(" Thank you."));
        assert!(is_silence_phrase("Okay."));
        assert!(is_silence_phrase("thanks for watching!"));
        assert!(!is_silence_phrase(""));
        assert!(!is_silence_phrase("Okay, let's go."));
        assert!(!is_silence_phrase("Toplantı yarın. Thank you."));
    }

    #[test]
    fn a_stock_phrase_from_a_piece_the_detector_heard_nothing_in_is_dropped() {
        assert_eq!(drop_silence_phrase(true, " Thank you.".into()), "");
        assert_eq!(drop_silence_phrase(true, "Okay.".into()), "");
        // A soft last word the detector missed is still kept.
        assert_eq!(
            drop_silence_phrase(true, "they can't be".into()),
            "they can't be"
        );
        // Heard speech keeps even a stock phrase.
        assert_eq!(drop_silence_phrase(false, "Okay.".into()), "Okay.");
    }
}
