//! Text evidence for microphone echo suppression.
//!
//! Adapted from Hex `src/meeting/transcript/echo_words.rs` and the
//! `tokens`/`tokens_match` helpers in `src/meeting/transcript/seam.rs`
//! (MIT, #3699); see ADR 0011. A microphone turn within 2.5 s of remote
//! speech is dropped when it repeats a remote sentence in order (three
//! words or more, with punctuation and mishearing drift allowed) or
//! continues a longer remote turn's tail (two words or more), even when
//! the signal envelope hears local speech. Order matters, so genuine
//! replies, reordered words and one-word backchannels stay.

use std::cell::OnceCell;

use crate::Source;
use crate::echo::Signal;
use crate::folder::TranscriptEntry;

/// Remote speech this far from a microphone turn can explain it: bleed is
/// near-instant, and the two tracks' chunk boundaries can place the same
/// moment a couple of seconds apart.
const ECHO_WINDOW_MS: u64 = 2_500;
/// Word-level segments closer than this are judged together.
const UTTERANCE_GAP_MS: u64 = 700;
const ECHO_SIMILARITY: f32 = 0.6;

/// Entries with at least this many words are also judged on their own.
const SENTENCE_WORDS: usize = 3;
/// A microphone turn that copies this many remote words in order is echo
/// even when the signal hears local speech: a deliberate double-talk reply
/// almost never repeats a whole sentence.
const COPY_WORDS: usize = 3;
/// The fewest words a fragment of a longer remote turn's tail needs. One
/// word alone is a backchannel ("Yeah", "Right"), not an echo.
const TAIL_WORDS: usize = 2;
/// How far a remote turn may start after the microphone turn it explains:
/// the two tracks' transcript timestamps of one moment differ by a few
/// hundred milliseconds.
const LEAD_MS: u64 = 500;

struct SystemEchoItem<'a> {
    start_ms: u64,
    end_ms: u64,
    max_end_ms: u64,
    text: &'a str,
    tokens: &'a OnceCell<Vec<String>>,
}

/// Drops microphone utterances that echo remote speech. Returns the kept
/// entries and how many microphone utterances were dropped. `signal`
/// classifies a microphone time span from the audio envelope.
pub(crate) fn suppress_echo(
    entries: Vec<TranscriptEntry>,
    signal: impl Fn(u64, u64) -> Option<Signal>,
) -> (Vec<TranscriptEntry>, u64) {
    let (mask, dropped_utterances) = suppress_echo_mask(&entries, &signal);
    let kept = entries
        .into_iter()
        .zip(mask)
        .filter_map(|(entry, dropped)| (!dropped).then_some(entry))
        .collect();
    (kept, dropped_utterances)
}

fn suppress_echo_mask(
    entries: &[TranscriptEntry],
    signal: &dyn Fn(u64, u64) -> Option<Signal>,
) -> (Vec<bool>, u64) {
    let mut sys_refs = entries
        .iter()
        .filter(|entry| entry.source == Source::System)
        .collect::<Vec<_>>();
    if !sys_refs.windows(2).all(|w| w[0].start_ms <= w[1].start_ms) {
        sys_refs.sort_by_key(|entry| entry.start_ms);
    }
    let cells: Vec<OnceCell<Vec<String>>> = (0..sys_refs.len()).map(|_| OnceCell::new()).collect();
    let mut running_end = 0_u64;
    let system: Vec<SystemEchoItem<'_>> = sys_refs
        .into_iter()
        .zip(&cells)
        .map(|(entry, tokens)| {
            running_end = running_end.max(entry.end_ms);
            SystemEchoItem {
                start_ms: entry.start_ms,
                end_ms: entry.end_ms,
                max_end_ms: running_end,
                text: &entry.text,
                tokens,
            }
        })
        .collect();
    let mut microphone = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.source == Source::Microphone)
        .collect::<Vec<_>>();
    microphone.sort_by_key(|(_, entry)| entry.start_ms);
    suppress_microphone_utterances(entries.len(), microphone, &system, signal)
}

fn suppress_microphone_utterances(
    total_len: usize,
    microphone: Vec<(usize, &TranscriptEntry)>,
    system: &[SystemEchoItem<'_>],
    signal: &dyn Fn(u64, u64) -> Option<Signal>,
) -> (Vec<bool>, u64) {
    let mut dropped = vec![false; total_len];
    if microphone.is_empty() {
        return (dropped, 0);
    }
    let mut utterances: Vec<Vec<(usize, &TranscriptEntry)>> = Vec::new();
    for (index, entry) in microphone {
        match utterances.last_mut() {
            Some(utterance)
                if entry
                    .start_ms
                    .saturating_sub(utterance.last().unwrap().1.end_ms)
                    <= UTTERANCE_GAP_MS =>
            {
                utterance.push((index, entry));
            }
            _ => utterances.push(vec![(index, entry)]),
        }
    }
    let is_echo = |spoken: &[String], start_ms: u64, end_ms: u64, allow_bag: bool| match signal(
        start_ms, end_ms,
    ) {
        Some(Signal::Bleed) => true,
        Some(Signal::Local) => verbatim_echo(spoken, start_ms, end_ms, system),
        None => {
            verbatim_echo(spoken, start_ms, end_ms, system)
                || (allow_bag && echo_score(spoken, start_ms, end_ms, system) >= ECHO_SIMILARITY)
        }
    };
    let mut dropped_utterances = 0;
    for utterance in utterances {
        let spoken = utterance
            .iter()
            .flat_map(|(_, entry)| tokens(&entry.text))
            .collect::<Vec<_>>();
        let end = utterance
            .iter()
            .map(|(_, entry)| entry.end_ms)
            .max()
            .unwrap_or_default();
        if is_echo(
            &spoken,
            utterance[0].1.start_ms,
            end,
            spoken.len() >= SENTENCE_WORDS,
        ) {
            dropped_utterances += 1;
            // Bleed can run straight into the user's own sentence; a sentence
            // the signal shows is local survives its echoing neighbours.
            for (index, entry) in utterance {
                let words = tokens(&entry.text);
                dropped[index] = signal(entry.start_ms, entry.end_ms) != Some(Signal::Local)
                    || verbatim_echo(&words, entry.start_ms, entry.end_ms, system);
            }
            continue;
        }
        if utterance.len() == 1 {
            continue;
        }
        for (index, entry) in utterance {
            let spoken = tokens(&entry.text);
            if is_echo(
                &spoken,
                entry.start_ms,
                entry.end_ms,
                spoken.len() >= SENTENCE_WORDS,
            ) {
                dropped_utterances += 1;
                dropped[index] = true;
            }
        }
    }
    (dropped, dropped_utterances)
}

/// Remote speech the microphone repeated as one ordered run of words: a
/// sentence of [`COPY_WORDS`] or more copied from a remote turn, or a
/// shorter fragment of a longer remote turn's tail. Order matters, so a
/// reply that reuses the same words in its own order is not a copy, and a
/// word or two that the remote turn happens to contain stays a backchannel.
fn verbatim_echo(
    spoken: &[String],
    start_ms: u64,
    end_ms: u64,
    remote: &[SystemEchoItem<'_>],
) -> bool {
    if spoken.len() < TAIL_WORDS {
        return false;
    }
    let start = start_ms.saturating_sub(ECHO_WINDOW_MS);
    let mut first = remote.partition_point(|item| item.start_ms < start);
    // A long remote turn can start before the window and still end inside it.
    while first > 0 && remote[first - 1].max_end_ms > start {
        first -= 1;
    }
    remote[first..]
        .iter()
        .take_while(|item| item.start_ms < end_ms + ECHO_WINDOW_MS)
        .any(|item| {
            // Echo follows the remote speech; the margins absorb the two
            // tracks' independent chunk boundaries.
            if item.end_ms <= start || item.start_ms > start_ms + LEAD_MS {
                return false;
            }
            let words = item.tokens.get_or_init(|| tokens(item.text));
            if spoken.len() > words.len() {
                return false;
            }
            if spoken.len() >= COPY_WORDS
                && words
                    .windows(spoken.len())
                    .any(|window| run_matches(window, spoken))
            {
                return true;
            }
            spoken.len() < words.len() && run_matches(&words[words.len() - spoken.len()..], spoken)
        })
}

/// Whether `spoken` is the remote run word for word, allowing the recognizers'
/// punctuation, case and light mishearing drift ([`tokens_match`]).
fn run_matches(remote: &[String], spoken: &[String]) -> bool {
    remote.len() == spoken.len()
        && remote
            .iter()
            .zip(spoken)
            .all(|(remote, local)| tokens_match(remote, local))
}

/// The share of `spoken` that remote speech within the echo window contains.
fn echo_score(spoken: &[String], start_ms: u64, end_ms: u64, remote: &[SystemEchoItem<'_>]) -> f32 {
    if spoken.is_empty() || remote.is_empty() {
        return 0.0;
    }
    let start = start_ms.saturating_sub(ECHO_WINDOW_MS);
    let end = end_ms + ECHO_WINDOW_MS;
    let upper = remote.partition_point(|item| item.start_ms < end);
    let mut first = upper;
    while first > 0 && remote[first - 1].max_end_ms > start {
        first -= 1;
    }
    let slice = &remote[first..upper];
    if slice.is_empty() {
        return 0.0;
    }
    let matched = spoken
        .iter()
        .filter(|token| {
            slice.iter().any(|item| {
                start < item.end_ms
                    && item
                        .tokens
                        .get_or_init(|| tokens(item.text))
                        .iter()
                        .any(|r| tokens_match(token, r))
            })
        })
        .count();
    matched as f32 / spoken.len() as f32
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn tokens_match(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    let left = left.chars().collect::<Vec<_>>();
    let right = right.chars().collect::<Vec<_>>();
    if left.len() < 3 || right.len() < 3 {
        return false;
    }
    let distance = edit_distance(&left, &right);
    1.0 - distance as f32 / left.len().max(right.len()) as f32 >= ECHO_SIMILARITY
}

fn edit_distance(left: &[char], right: &[char]) -> usize {
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    let mut current = vec![0; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != right_char);
            current[column + 1] = substitution
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(source: Source, start_ms: u64, end_ms: u64, text: &str) -> TranscriptEntry {
        TranscriptEntry {
            source,
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    #[test]
    fn a_verbatim_copy_is_echo_even_when_the_signal_hears_local_speech() {
        let entries = vec![
            entry(
                Source::System,
                1_000,
                4_000,
                "Please send the revised release checklist tomorrow.",
            ),
            entry(
                Source::Microphone,
                1_300,
                4_300,
                "Please send the revised release checklist tomorrow.",
            ),
        ];
        let (kept, count) = suppress_echo(entries, |_, _| Some(Signal::Local));
        assert_eq!(count, 1);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].source, Source::System);
    }

    #[test]
    fn punctuation_and_case_drift_do_not_hide_an_echo() {
        let entries = vec![
            entry(
                Source::System,
                10_000,
                12_400,
                "Does it have AISDK support?",
            ),
            entry(
                Source::Microphone,
                10_400,
                12_800,
                "does it have aisdk support",
            ),
        ];
        let (kept, count) = suppress_echo(entries, |_, _| None);
        assert_eq!(count, 1);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn a_trailing_fragment_of_a_remote_turn_is_echo() {
        // Real Slack huddle bleed: the microphone re-hears the end of the
        // remote sentence as its own turn.
        let entries = vec![
            entry(
                Source::System,
                49_000,
                52_000,
                "That's not a thing anymore, remember?",
            ),
            entry(Source::Microphone, 51_400, 52_600, "anymore, remember?"),
        ];
        for signal in [Signal::Local, Signal::Bleed] {
            let (kept, count) = suppress_echo(entries.clone(), |_, _| Some(signal));
            assert_eq!(count, 1, "{signal:?}");
            assert_eq!(kept.len(), 1, "{signal:?}");
            assert_eq!(kept[0].source, Source::System);
        }
        let (kept, count) = suppress_echo(entries, |_, _| None);
        assert_eq!(count, 1);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn an_echo_two_and_a_half_seconds_behind_the_remote_turn_is_dropped() {
        let entries = vec![
            entry(Source::System, 10_000, 12_000, "Ship the beta on Friday."),
            entry(
                Source::Microphone,
                14_000,
                15_800,
                "Ship the beta on Friday.",
            ),
        ];
        let (kept, count) = suppress_echo(entries, |_, _| Some(Signal::Local));
        assert_eq!(count, 1);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn genuine_overlapping_speech_is_kept() {
        let entries = vec![
            entry(
                Source::System,
                1_000,
                4_000,
                "Please send the revised release checklist tomorrow.",
            ),
            // Same moment, different words: double-talk.
            entry(
                Source::Microphone,
                1_050,
                3_800,
                "Wait, which checklist are we sending?",
            ),
            // The user starts first and keeps their own words.
            entry(
                Source::Microphone,
                1_200,
                3_900,
                "The release checklist is on the wiki.",
            ),
        ];
        let (kept, count) = suppress_echo(entries, |_, _| Some(Signal::Local));
        assert_eq!(count, 0);
        assert_eq!(
            kept.iter()
                .filter(|entry| entry.source == Source::Microphone)
                .count(),
            2
        );
    }

    #[test]
    fn one_word_backchannels_that_the_remote_turn_contains_are_kept() {
        let entries = vec![
            entry(
                Source::System,
                10_000,
                12_000,
                "Punch it down a few points, right?",
            ),
            entry(Source::Microphone, 11_000, 11_400, "Right."),
            entry(Source::Microphone, 12_600, 13_000, "Yeah."),
        ];
        // Bleed means the signal itself says the microphone heard the
        // call, so only a signal that finds local speech is tested here.
        for signal in [Some(Signal::Local), None] {
            let (kept, count) = suppress_echo(entries.clone(), move |_, _| signal);
            assert_eq!(count, 0, "{signal:?}");
            assert_eq!(kept.len(), 3, "{signal:?}");
        }
    }
}
