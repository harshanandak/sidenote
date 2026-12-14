//! Ported from Hex `src/meeting/delta.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Adapted to Sidenote types; Hex-default behaviour is preserved. The paste cursor and turn formatting are Hex's; reading entries through Hex's live transcript flush (`entries_for_copy`, `transcript_markdown_for_manifest`) is not ported, because Sidenote reads final meeting folders through its own listener and router.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Duration;

use crate::Source;
use crate::folder::{TranscriptEntry, coalesce_transcript};

static MEETING_PASTE_CURSOR: OnceLock<Mutex<MeetingPasteCursor>> = OnceLock::new();

/// The shared paste cursor for this process.
pub fn shared_paste_cursor() -> &'static Mutex<MeetingPasteCursor> {
    MEETING_PASTE_CURSOR.get_or_init(Default::default)
}

/// What was already handed out: for each source, the capture time spans of the entries pasted. The in-call transcript can still change near its live edge, and the final transcript replaces it after Stop, so the cursor follows time rather than identical entries. An entry is new when its midpoint lies outside every pasted span, so text the final pass recovers for audio the in-call transcript skipped is still pasted later.
#[derive(Clone, Debug, Default)]
pub struct MeetingPasteCursor {
    meeting_id: Option<String>,
    copied: [Vec<(u64, u64)>; 2],
}

/// Pasted spans closer than this merge, so a sentence split differently in the final transcript is not pasted again through the pause between two pasted ones.
const PASTE_SPAN_JOIN_MS: u64 = 1_500;

impl MeetingPasteCursor {
    fn unseen(&self, id: &str, entries: &[TranscriptEntry]) -> Vec<TranscriptEntry> {
        let same_meeting = self.meeting_id.as_deref() == Some(id);
        let mut unseen = entries
            .iter()
            .filter(|entry| {
                let middle = entry.start_ms.saturating_add(entry.end_ms) / 2;
                !same_meeting
                    || !self.copied[cursor_slot(entry.source)]
                        .iter()
                        .any(|&(start, end)| start <= middle && middle <= end)
            })
            .cloned()
            .collect::<Vec<_>>();
        unseen.sort_by_key(|entry| entry.start_ms);
        unseen
    }

    /// Number of coalesced speaker turns available since the last committed copy or paste for `id`.
    pub fn pending_turn_count(&self, id: &str, entries: &[TranscriptEntry]) -> usize {
        coalesce_transcript(self.unseen(id, entries)).len()
    }

    /// Formats unseen entries for `id`, runs `commit_output`, and advances the cursor only if `commit_output` succeeds.
    pub fn consume_entries(
        &mut self,
        id: &str,
        entries: &[TranscriptEntry],
        commit_output: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<String, String> {
        let unseen = self.unseen(id, entries);
        let text = format_meeting_delta(&unseen)?;
        commit_output(&text)?;
        if self.meeting_id.as_deref() != Some(id) {
            self.meeting_id = Some(id.to_string());
            self.copied = Default::default();
        }
        for entry in unseen {
            let spans = &mut self.copied[cursor_slot(entry.source)];
            spans.push((entry.start_ms, entry.end_ms));
            spans.sort_unstable();
            let mut merged: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
            for &(start, end) in spans.iter() {
                match merged.last_mut() {
                    Some(last) if start <= last.1.saturating_add(PASTE_SPAN_JOIN_MS) => {
                        last.1 = last.1.max(end)
                    }
                    _ => merged.push((start, end)),
                }
            }
            *spans = merged;
        }
        Ok(text)
    }
}

fn cursor_slot(source: Source) -> usize {
    match source {
        Source::System => 0,
        Source::Microphone => 1,
    }
}

/// Speaker turns of `entries`, which must be in time order.
pub fn format_meeting_delta(entries: &[TranscriptEntry]) -> Result<String, String> {
    if entries.is_empty() {
        return Err("no new meeting transcript is available".to_owned());
    }
    Ok(coalesce_transcript(entries.iter().cloned())
        .into_iter()
        .map(|entry| format!("{}: {}", entry.source.label(), entry.text))
        .collect::<Vec<_>>()
        .join("\n\n"))
}

/// How long a copy of new turns waits for the recording's audio up to the click to be transcribed. That is the next audio packet (milliseconds), a meeting chunk already running, and each source's last few seconds, so it usually takes under a second; three seconds leaves room for a slower worker while still feeling like a response to the click.
pub const COPY_TRANSCRIBE_WAIT: Duration = Duration::from_secs(3);

/// Speaker turns in `entries` that the shared cursor has not handed out.
pub fn pending_delta_turns(id: &str, entries: &[TranscriptEntry]) -> usize {
    shared_paste_cursor()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .pending_turn_count(id, entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(source: Source, start_ms: u64, end_ms: u64, text: &str) -> TranscriptEntry {
        TranscriptEntry {
            source,
            start_ms,
            end_ms,
            text: text.to_owned(),
        }
    }

    #[test]
    fn copied_spans_are_not_handed_out_twice() {
        let mut cursor = MeetingPasteCursor::default();
        let entries = vec![
            entry(Source::System, 0, 1_000, "hello"),
            entry(Source::Microphone, 2_000, 3_000, "hi there"),
        ];
        assert_eq!(cursor.pending_turn_count("1", &entries), 2);
        let text = cursor.consume_entries("1", &entries, |_| Ok(())).unwrap();
        assert_eq!(text, "Them: hello\n\nYou: hi there");
        assert_eq!(cursor.pending_turn_count("1", &entries), 0);
        let mut more = entries.clone();
        more.push(entry(Source::System, 8_000, 9_000, "again"));
        assert_eq!(cursor.pending_turn_count("1", &more), 1);
        assert_eq!(cursor.pending_turn_count("2", &more), 3);
    }

    #[test]
    fn a_failed_commit_does_not_advance_the_cursor() {
        let mut cursor = MeetingPasteCursor::default();
        let entries = vec![entry(Source::System, 0, 1_000, "hello")];
        assert!(
            cursor
                .consume_entries("1", &entries, |_| Err("no paste target".to_owned()))
                .is_err()
        );
        assert_eq!(cursor.pending_turn_count("1", &entries), 1);
    }

    #[test]
    fn empty_deltas_are_refused() {
        assert!(format_meeting_delta(&[]).is_err());
    }
}
