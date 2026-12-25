use super::{Meeting, SearchHit, SearchSource, snippet_with_ranges};
use crate::core::recognition::scorer::EditBuffer;
use std::ops::Range;

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.match_indices(|c: char| {
        c.is_whitespace() || c.is_ascii_punctuation() || "—–“”‘’।".contains(c)
    })
    .chain(std::iter::once((text.len(), "")))
    .filter_map(move |(end, separator)| {
        let at = start;
        start = end + separator.len();
        (at < end).then(|| (at, &text[at..end]))
    })
}

struct Term {
    letters: Vec<char>,
    limit: usize,
}

struct Found<'a> {
    text: &'a str,
    source: SearchSource,
    range: Range<usize>,
    edits: usize,
}

pub(super) struct Matcher {
    terms: Vec<Term>,
    buffer: EditBuffer,
    lower: String,
}

pub(super) type Ranked = ((u8, usize), SearchHit);

impl Matcher {
    pub(super) fn new(query: &str) -> Option<Self> {
        let terms: Vec<_> = words(query)
            .map(|(_, word)| {
                let letters: Vec<_> = word.chars().collect();
                let limit = if word.chars().any(char::is_numeric) {
                    0
                } else {
                    usize::from(letters.len() >= 4) + usize::from(letters.len() >= 8)
                };
                Term { letters, limit }
            })
            .collect();
        if terms.is_empty() || (terms.len() == 1 && terms[0].limit == 0) {
            return None;
        }
        Some(Self {
            terms,
            buffer: EditBuffer::default(),
            lower: String::new(),
        })
    }

    pub(super) fn find(&mut self, meeting: &Meeting, transcript: bool) -> Option<Ranked> {
        let mut matches: Vec<Option<Found<'_>>> = self.terms.iter().map(|_| None).collect();
        for (text, source) in meeting
            .search_fields()
            .take_while(|(_, s)| transcript || *s != SearchSource::Transcript)
        {
            for (start, word) in words(text) {
                let first = word.chars().next()?.to_lowercase().next()?;
                let mut normalized = false;
                for (term, slot) in self.terms.iter().zip(&mut matches) {
                    if first != term.letters[0]
                        || slot
                            .as_ref()
                            .is_some_and(|m| m.source != source || m.edits == 0)
                    {
                        continue;
                    }
                    if !normalized {
                        self.lower.clear();
                        self.lower.extend(word.chars().flat_map(char::to_lowercase));
                        normalized = true;
                    }
                    if self.lower.chars().count().abs_diff(term.letters.len()) > term.limit {
                        continue;
                    }
                    let edits = if self.lower.chars().eq(term.letters.iter().copied()) {
                        0
                    } else if term.limit == 0 || self.lower.chars().any(char::is_numeric) {
                        continue;
                    } else {
                        self.buffer.distance(&term.letters, &self.lower, term.limit)
                    };
                    if edits <= term.limit
                        && slot.as_ref().is_none_or(|m| edits < m.edits)
                        && (source != SearchSource::Transcript
                            || meeting.search.contains(&self.lower))
                    {
                        *slot = Some(Found {
                            text,
                            source,
                            range: start..start + word.len(),
                            edits,
                        });
                    }
                }
            }
            if matches.iter().all(|slot| {
                slot.as_ref()
                    .is_some_and(|m| m.source != source || m.edits == 0)
            }) {
                break;
            }
        }
        let found = matches.into_iter().collect::<Option<Vec<_>>>()?;
        let first = found.iter().min_by_key(|m| m.source as u8)?;
        let mut ranges: Vec<_> = found
            .iter()
            .filter(|m| std::ptr::eq(m.text, first.text))
            .map(|m| m.range.clone())
            .collect();
        ranges.sort_unstable_by_key(|r| r.start);
        ranges.dedup();
        Some((
            (first.source as u8, found.iter().map(|m| m.edits).sum()),
            SearchHit {
                meeting_id: meeting.id.clone(),
                source: first.source,
                snippet: snippet_with_ranges(first.text, ranges),
            },
        ))
    }
}

pub(super) fn ranked<'a>(
    query: &str,
    meetings: impl Iterator<Item = &'a Meeting>,
) -> impl Iterator<Item = SearchHit> {
    let mut hits = Vec::new();
    if let Some(mut matcher) = Matcher::new(query) {
        hits.extend(meetings.filter_map(|m| matcher.find(m, true)));
        hits.sort_by_key(|h| h.0);
    }
    hits.into_iter().map(|(_, hit)| hit)
}
