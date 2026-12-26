//! Speech comes in short fragments ("what data", "okay", "you need there"). The transcript shows
//! a run from one speaker as one paragraph, under one time and one name.
use sidenote::core::{Line, meeting_parts::Part, meeting_router::Transcript};
use std::{borrow::Cow, ops::Range, sync::Arc};

/// A fragment more than this many seconds after the one before starts a new paragraph.
const MAX_GAP_SECONDS: u64 = 30;
/// A paragraph stops growing near this many characters, so a long monologue still has breaks.
const MAX_CHARS: usize = 600;

#[derive(Clone)]
pub struct Paragraph {
    /// The first and last transcript line in the paragraph.
    pub first: usize,
    pub last: usize,
    pub text: String,
    pub resumed: bool,
    pub matches_filter: bool,
}

impl Paragraph {
    /// The first line's time, speaker and language stand for the paragraph.
    pub fn line<'a>(&self, lines: &'a [Line]) -> &'a Line {
        &lines[self.first]
    }
}

#[derive(Clone)]
pub(super) struct TranscriptInput<'a> {
    pub id: Cow<'a, str>,
    pub routed_revision: Cow<'a, str>,
    // Retaining this snapshot makes its allocation identity the line revision.
    pub lines: Arc<[Line]>,
    pub parts: Cow<'a, [Part]>,
    pub original: bool,
    pub filter: Cow<'a, str>,
    pub cited_line: Option<usize>,
}

impl TranscriptInput<'_> {
    fn into_owned(self) -> TranscriptInput<'static> {
        TranscriptInput {
            id: Cow::Owned(self.id.into_owned()),
            routed_revision: Cow::Owned(self.routed_revision.into_owned()),
            lines: self.lines,
            parts: Cow::Owned(self.parts.into_owned()),
            original: self.original,
            filter: Cow::Owned(self.filter.into_owned()),
            cited_line: self.cited_line,
        }
    }

    fn same_structure(&self, other: &TranscriptInput<'_>) -> bool {
        self.id == other.id
            && self.routed_revision == other.routed_revision
            && self.original == other.original
            && self.cited_line == other.cited_line
            && Arc::ptr_eq(&self.lines, &other.lines)
            && self.parts.len() == other.parts.len()
            && self
                .parts
                .iter()
                .zip(other.parts.iter())
                .all(|(a, b)| a.id == b.id && a.duration_ms == b.duration_ms)
    }

    fn matches(&self, other: &TranscriptInput<'_>) -> bool {
        self.filter == other.filter && self.same_structure(other)
    }
}

struct StructuralTranscript {
    lines: Arc<[Line]>,
    paragraphs: Vec<Paragraph>,
    has_speaker: bool,
    haystacks: Option<(String, Vec<Range<usize>>)>,
}

impl StructuralTranscript {
    fn new(input: &TranscriptInput<'_>, routed: Option<&Transcript>) -> Self {
        let lines = routed.filter(|_| input.original).map_or_else(
            || Arc::clone(&input.lines),
            |routed| routed.original_lines().into(),
        );
        let mut offset = 0u64;
        let boundaries: Vec<_> = input
            .parts
            .iter()
            .take(input.parts.len().saturating_sub(1))
            .filter_map(|part| {
                offset = offset.saturating_add(part.duration_ms);
                lines
                    .iter()
                    .position(|line| line.seconds.is_some_and(|s| s >= offset / 1000))
            })
            .collect();
        let paragraphs = paragraphs_between(&lines, input.cited_line, &boundaries);
        Self {
            has_speaker: lines.iter().any(|line| !line.who.is_empty()),
            lines,
            paragraphs,
            haystacks: None,
        }
    }

    fn filter_haystacks(&mut self) -> (&str, &[Range<usize>]) {
        let (buf, ranges) = self.haystacks.get_or_insert_with(|| {
            let total: usize = self
                .paragraphs
                .iter()
                .map(|p| p.line(&self.lines).who.len() + 1 + p.text.len())
                .sum();
            let mut buf = String::with_capacity(total);
            let mut ranges = Vec::with_capacity(self.paragraphs.len());
            for paragraph in &self.paragraphs {
                let start = buf.len();
                push_lowercase(&mut buf, &paragraph.line(&self.lines).who);
                buf.push(' ');
                push_lowercase(&mut buf, &paragraph.text);
                ranges.push(start..buf.len());
            }
            (buf, ranges)
        });
        (buf.as_str(), ranges.as_slice())
    }

    fn apply_filter(&mut self, filter: &str) -> PreparedTranscript {
        let mut paragraphs = self.paragraphs.clone();
        if !filter.is_empty() {
            let (buf, ranges) = self.filter_haystacks();
            for (paragraph, range) in paragraphs.iter_mut().zip(ranges) {
                paragraph.matches_filter = buf[range.clone()].contains(filter);
            }
        }
        PreparedTranscript {
            lines: Arc::clone(&self.lines),
            paragraphs,
            has_speaker: self.has_speaker,
        }
    }
}

fn push_lowercase(out: &mut String, text: &str) {
    if text.is_ascii() {
        let start = out.len();
        out.push_str(text);
        out[start..].make_ascii_lowercase();
    } else {
        out.push_str(&text.to_lowercase());
    }
}

pub(super) struct PreparedTranscript {
    pub lines: Arc<[Line]>,
    pub paragraphs: Vec<Paragraph>,
    pub has_speaker: bool,
}

#[derive(Default)]
pub(super) struct ParagraphCache {
    structural: Option<Box<(TranscriptInput<'static>, StructuralTranscript)>>,
    entry: Option<Box<(TranscriptInput<'static>, Arc<PreparedTranscript>)>>,
    #[cfg(test)]
    pub(super) structural_builds: usize,
    #[cfg(test)]
    pub(super) haystack_builds: usize,
}

impl ParagraphCache {
    pub fn prepare(
        &mut self,
        routed: Option<&Transcript>,
        input: TranscriptInput<'_>,
    ) -> Arc<PreparedTranscript> {
        if let Some(cached) = &self.entry
            && cached.0.matches(&input)
        {
            return Arc::clone(&cached.1);
        }
        let reuse = self
            .structural
            .as_ref()
            .is_some_and(|cached| cached.0.same_structure(&input));
        if !reuse {
            #[cfg(test)]
            {
                self.structural_builds += 1;
            }
            let structural = StructuralTranscript::new(&input, routed);
            let owned = TranscriptInput {
                filter: Cow::Borrowed(""),
                ..input.clone().into_owned()
            };
            self.structural = Some(Box::new((owned, structural)));
        }
        let structural = &mut self.structural.as_mut().unwrap().1;
        #[cfg(test)]
        let had_haystacks = structural.haystacks.is_some();
        let prepared = Arc::new(structural.apply_filter(input.filter.as_ref()));
        #[cfg(test)]
        if !had_haystacks && structural.haystacks.is_some() {
            self.haystack_builds += 1;
        }
        self.entry = Some(Box::new((input.into_owned(), Arc::clone(&prepared))));
        prepared
    }
}

fn char_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.chars().count()
    }
}

/// Groups consecutive lines of one speaker and language. `apart` is a line that must stand on its
/// own, such as the one a summary point cites: it is found by its own key and highlight.
fn paragraphs_between(lines: &[Line], apart: Option<usize>, breaks: &[usize]) -> Vec<Paragraph> {
    let mut out: Vec<Paragraph> = Vec::with_capacity(lines.len().min(256));
    let mut open_chars: usize = 0;
    for (i, line) in lines.iter().enumerate() {
        let resumed = !breaks.is_empty() && breaks.contains(&i);
        let line_chars = char_len(&line.text);
        if let Some(open) = out.last_mut()
            && !resumed
            && !line.who.is_empty()
            && line.who == open.line(lines).who
            && line.language == open.line(lines).language
            && apart != Some(i)
            && apart != Some(open.last)
            && open_chars + line_chars < MAX_CHARS
            && match (lines[open.last].seconds, line.seconds) {
                (Some(before), Some(now)) => now.saturating_sub(before) <= MAX_GAP_SECONDS,
                _ => true,
            }
        {
            let trimmed = line.text.trim();
            open.text.push(' ');
            open.text.push_str(trimmed);
            open_chars += 1 + char_len(trimmed);
            open.last = i;
            continue;
        }
        let text = line.text.trim().to_string();
        open_chars = char_len(&text);
        out.push(Paragraph {
            first: i,
            last: i,
            text,
            resumed,
            matches_filter: true,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraphs(lines: &[Line], apart: Option<usize>) -> Vec<Paragraph> {
        paragraphs_between(lines, apart, &[])
    }

    fn line(seconds: u64, who: &str, text: &str) -> Line {
        Line {
            at: format!("{}:{:02}", seconds / 60, seconds % 60),
            seconds: Some(seconds),
            who: who.into(),
            language: "English".into(),
            text: text.into(),
        }
    }

    #[test]
    fn fragments_from_one_speaker_read_as_one_paragraph() {
        let lines = [
            line(0, "You", "Okay"),
            line(3, "You", "what data"),
            line(5, "You", "okay"),
            line(21, "Maya", "Sure"),
        ];
        let out = paragraphs(&lines, None);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].first, out[0].last), (0, 2));
        assert_eq!(out[0].text, "Okay what data okay");
        assert_eq!(out[0].line(&lines).at, "0:00");
        assert_eq!(
            (out[1].first, out[1].last, out[1].text.as_str()),
            (3, 3, "Sure")
        );
    }

    #[test]
    fn a_long_silence_or_a_new_language_starts_a_new_paragraph() {
        let mut lines = [
            line(0, "You", "Okay"),
            line(80, "You", "Good"),
            line(82, "You", "Fine"),
        ];
        assert_eq!(paragraphs(&lines, None).len(), 2);
        lines[2].language = "Telugu".into();
        assert_eq!(paragraphs(&lines, None).len(), 3);
    }

    #[test]
    fn lines_without_a_speaker_stay_separate() {
        let lines = [line(0, "", "First line"), line(2, "", "Second line")];
        assert_eq!(paragraphs(&lines, None).len(), 2);
    }

    #[test]
    fn the_cited_line_stays_on_its_own_so_it_can_be_found_and_marked() {
        let lines = [
            line(0, "You", "one"),
            line(2, "You", "two"),
            line(4, "You", "three"),
        ];
        let out = paragraphs(&lines, Some(1));
        let spans: Vec<_> = out.iter().map(|p| (p.first, p.last)).collect();
        assert_eq!(spans, [(0, 0), (1, 1), (2, 2)]);
    }

    #[test]
    fn a_monologue_still_breaks_into_paragraphs() {
        let words = "word ".repeat(40);
        let lines: Vec<Line> = (0..10).map(|i| line(i * 5, "Maya", &words)).collect();
        let out = paragraphs(&lines, None);
        assert!(out.len() > 1);
        assert!(out.iter().all(|p| p.text.chars().count() < MAX_CHARS + 210));
        assert_eq!(out.iter().map(|p| p.last - p.first + 1).sum::<usize>(), 10);
    }
}
