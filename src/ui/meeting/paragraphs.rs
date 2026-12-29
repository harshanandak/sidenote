//! Speech comes in short fragments ("what data", "okay", "you need there"). The transcript shows
//! a run from one speaker as one paragraph, under one time and one name.
use sidenote::core::{
    Line, SegmentSource, SegmentTarget, meeting_parts::Part, meeting_router::Transcript,
};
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
    source: Option<Arc<SourceMap>>,
}

struct SourceMap {
    source: SegmentSource,
    /// Present only when parsing the export omitted empty untimed slots from the display.
    ordinals: Option<Vec<usize>>,
}

impl SourceMap {
    fn verified(
        input: &TranscriptInput<'_>,
        lines: &Arc<[Line]>,
        routed: Option<&Transcript>,
        export: &str,
    ) -> Option<Self> {
        let part = match input.parts.as_ref() {
            [] => None,
            [part] if !part.id.is_empty() => Some(part.id.as_str()),
            _ => return None,
        };
        if input.id.is_empty() {
            return None;
        }
        if input.original && routed.is_some() {
            return Some(Self {
                source: SegmentSource::new(&input.id, part, Arc::clone(lines)),
                ordinals: None,
            });
        }
        if lines.iter().any(|l| l.language.ends_with(", translated")) {
            return None;
        }
        if let Some(routed) = routed
            && !routed
                .segments
                .iter()
                .map(|s| &s.text_original)
                .eq(lines.iter().map(|l| &l.text))
        {
            return None;
        }
        let source = SegmentSource::parse(&input.id, part, export);
        let slots = source.lines();
        if slots.len() == lines.len() {
            return Some(Self {
                source: source.with_display_lines(lines)?,
                ordinals: None,
            });
        }
        let ordinals: Vec<_> = slots
            .iter()
            .enumerate()
            .filter(|(_, l)| l.seconds.is_some() || !l.text.is_empty())
            .map(|(i, _)| i)
            .collect();
        if !ordinals
            .iter()
            .map(|&i| &slots[i].text)
            .eq(lines.iter().map(|l| &l.text))
        {
            return None;
        }
        Some(Self {
            source,
            ordinals: Some(ordinals),
        })
    }
}

impl Paragraph {
    /// Each verified source slot and its UTF-8 byte range, excluding the inserted spaces.
    pub fn source_spans(&self) -> impl Iterator<Item = (SegmentTarget, Range<usize>)> + '_ {
        let mut start = 0;
        (self.first..=self.last).map_while(move |line| {
            let map = self.source.as_ref()?;
            let ordinal = map.ordinals.as_ref().map_or(line, |indices| indices[line]);
            let target = map.source.target(ordinal)?;
            let end = start + map.source.lines()[ordinal].text.trim().len();
            let range = start..end;
            start = end + 1;
            Some((target, range))
        })
    }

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
    fn new(input: &TranscriptInput<'_>, routed: Option<&Transcript>, export: Option<&str>) -> Self {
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
        let source = export
            .and_then(|raw| SourceMap::verified(input, &lines, routed, raw))
            .map(Arc::new);
        let paragraphs = paragraphs_between(&lines, input.cited_line, &boundaries, source);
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
                if paragraph.source.is_some() {
                    for (_, span) in paragraph.source_spans() {
                        buf.push(' ');
                        push_lowercase(&mut buf, &paragraph.text[span]);
                    }
                } else {
                    buf.push(' ');
                    push_lowercase(&mut buf, &paragraph.text);
                }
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
    export: Option<String>,
    structural: Option<Box<(TranscriptInput<'static>, StructuralTranscript)>>,
    entry: Option<Box<(TranscriptInput<'static>, Arc<PreparedTranscript>)>>,
    #[cfg(test)]
    pub(super) structural_builds: usize,
    #[cfg(test)]
    pub(super) haystack_builds: usize,
}

impl ParagraphCache {
    #[cfg(test)]
    pub fn prepare(
        &mut self,
        routed: Option<&Transcript>,
        input: TranscriptInput<'_>,
    ) -> Arc<PreparedTranscript> {
        self.prepare_with_export(routed, None, input)
    }

    pub fn prepare_with_export(
        &mut self,
        routed: Option<&Transcript>,
        export: Option<&str>,
        input: TranscriptInput<'_>,
    ) -> Arc<PreparedTranscript> {
        if self.export.as_deref() != export {
            self.export = export.map(str::to_owned);
            self.structural = None;
            self.entry = None;
        }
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
            let structural = StructuralTranscript::new(&input, routed, export);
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
fn paragraphs_between(
    lines: &[Line],
    apart: Option<usize>,
    breaks: &[usize],
    source: Option<Arc<SourceMap>>,
) -> Vec<Paragraph> {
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
            source: source.clone(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraphs(lines: &[Line], apart: Option<usize>) -> Vec<Paragraph> {
        let source = SegmentSource::new("meeting", None, lines.to_vec().into());
        paragraphs_between(
            lines,
            apart,
            &[],
            Some(Arc::new(SourceMap {
                source,
                ordinals: None,
            })),
        )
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
    fn source_spans_survive_citation_breaks_and_filtering() {
        let lines = [
            line(1, "You", "  猫🌿 "),
            line(1, "You", "  "),
            line(1, "You", "猫🌿"),
            line(2, "You", " é "),
        ];
        let grouped = paragraphs(&lines, None);
        let p = &grouped[0];
        assert_eq!(p.text, "猫🌿  猫🌿 é");
        let cited = paragraphs(&lines, Some(1));
        assert_eq!(cited.len(), 3);
        assert_eq!(cited[1].source_spans().count(), 1);
        let mut cited_spans = cited.iter().flat_map(Paragraph::source_spans);
        for (i, expected) in [0..7, 8..8, 9..16, 17..19].into_iter().enumerate() {
            let (target, range) = p.source_spans().nth(i).unwrap();
            assert_eq!(target.ordinal(), i);
            assert_eq!(range, expected);
            assert_eq!(&p.text[range], lines[i].text.trim());
            let row = &cited[i.min(2)];
            let (after, bytes) = cited_spans.next().unwrap();
            assert_eq!(after, target);
            assert_eq!(&row.text[bytes], lines[i].text.trim());
            assert!(
                row.source
                    .as_ref()
                    .unwrap()
                    .source
                    .resolve(&target, &lines[i].text)
                    .is_some()
            );
        }
        let mut structure = StructuralTranscript {
            lines: lines.to_vec().into(),
            paragraphs: grouped,
            has_speaker: true,
            haystacks: None,
        };
        assert!(structure.apply_filter("猫🌿  猫🌿 é").paragraphs[0].matches_filter);
        let filtered = structure.apply_filter("absent");
        let row = &filtered.paragraphs[0];
        assert!(!row.matches_filter);
        assert!(Arc::ptr_eq(
            row.source.as_ref().unwrap(),
            structure.paragraphs[0].source.as_ref().unwrap()
        ));
        assert_eq!(
            row.source_spans().nth(2).unwrap().0,
            cited[2].source_spans().next().unwrap().0
        );
    }

    #[test]
    fn export_changes_remap_hidden_slots_without_changing_the_reading() {
        let raw = "Speaker A: first\nSpeaker A:\nSpeaker A: last";
        let lines: Arc<[Line]> = sidenote::core::parse_transcript(raw).into();
        assert_eq!(lines.len(), 2);
        let input = TranscriptInput {
            id: "meeting".into(),
            routed_revision: "".into(),
            lines,
            parts: Cow::Borrowed(&[]),
            original: false,
            filter: "".into(),
            cited_line: None,
        };
        let mut cache = ParagraphCache::default();
        let grouped = cache.prepare_with_export(None, Some(raw), input.clone());
        let p = &grouped.paragraphs[0];
        assert_eq!(p.text, "first last");
        let (target, span) = p.source_spans().nth(1).unwrap();
        assert_eq!(target.ordinal(), 2);
        assert_eq!(&p.text[span], "last");
        assert!(
            SegmentSource::parse("meeting", None, raw)
                .resolve(&target, "last")
                .is_some()
        );
        assert!(Arc::ptr_eq(
            &grouped,
            &cache.prepare_with_export(None, Some(raw), input.clone())
        ));
        assert_eq!(cache.structural_builds, 1);

        let changed = "Speaker A: first\nSpeaker A: last";
        let fresh = cache.prepare_with_export(None, Some(changed), input.clone());
        let (after, _) = fresh.paragraphs[0].source_spans().nth(1).unwrap();
        assert_eq!(after.ordinal(), 1);
        assert_ne!(target, after);
        for raw in [Some("Speaker A: unrelated\nSpeaker A: last"), None] {
            let unverified = cache.prepare_with_export(None, raw, input.clone());
            assert_eq!(unverified.paragraphs[0].text, "first last");
            assert!(unverified.paragraphs[0].source_spans().next().is_none());
        }
        let translated = "[00:00:01] You (Hindi, translated): hello";
        let mut input = input;
        input.lines = sidenote::core::parse_transcript(translated).into();
        let reading = cache.prepare_with_export(None, Some(translated), input);
        assert_eq!(reading.paragraphs[0].text, "hello");
        assert!(reading.paragraphs[0].source_spans().next().is_none());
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
