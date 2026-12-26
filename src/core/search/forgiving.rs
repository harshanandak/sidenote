use super::{
    Meeting, SearchHit, SearchSource,
    first::{Candidate, Key},
};
use crate::core::recognition::scorer::EditBuffer;
use std::ops::Range;

pub(super) fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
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
    spelling: String,
    letters: Vec<char>,
    limit: usize,
}

impl Term {
    fn score(&self, word: &str, buffer: &mut EditBuffer) -> Option<(u8, usize)> {
        if word == self.spelling {
            return Some((0, 0));
        }
        if word.starts_with(&self.spelling) {
            return Some((1, 0));
        }
        if self.limit == 0
            || word.chars().count().abs_diff(self.letters.len()) > self.limit
            || word.chars().any(char::is_numeric)
        {
            return None;
        }
        let edits = buffer.distance(&self.letters, word, self.limit);
        (edits <= self.limit).then_some((3, edits))
    }
}

struct Found<'a> {
    text: &'a str,
    source: SearchSource,
    range: Range<usize>,
}

pub(super) struct Matcher {
    terms: Vec<Term>,
    buffer: EditBuffer,
    lower: String,
}

pub(super) type Ranked = (Key, SearchHit);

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
                Term {
                    spelling: word.to_owned(),
                    letters,
                    limit,
                }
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
        let (key, candidate) = self.candidate(meeting, transcript, None)?;
        Some((key, candidate.finish()))
    }

    pub(super) fn candidate<'a>(
        &mut self,
        meeting: &'a Meeting,
        transcript: bool,
        cutoff: Option<Key>,
    ) -> Option<(Key, Candidate<'a>)> {
        let mut best = Vec::with_capacity(self.terms.len());
        let mut tier = 0;
        let mut edits = 0;
        for term in &self.terms {
            let mut choice = None;
            let cache = &meeting.search;
            let initial = term.letters[0];
            let start = cache.words.partition_point(|range| {
                cache.text[range.clone()]
                    .chars()
                    .next()
                    .is_some_and(|c| c < initial)
            });
            for range in &cache.words[start..] {
                let word = &cache.text[range.clone()];
                if !word.starts_with(initial) {
                    break;
                }
                let source = cache.source_ends.partition_point(|&end| end <= range.start);
                if !transcript && source == cache.source_ends.len() {
                    continue;
                }
                let Some(score) = term.score(word, &mut self.buffer) else {
                    continue;
                };
                let key = (score.0, source, score.1, range.start, word);
                if choice.is_none_or(|old| key < old) {
                    choice = Some(key);
                }
                if score.0 == 0 {
                    break;
                }
            }
            let (quality, _, distance, _, word) = choice?;
            tier = tier.max(quality);
            edits += distance;
            best.push(word);
        }
        let mut matches: Vec<Option<Found<'_>>> = self.terms.iter().map(|_| None).collect();
        for (text, source) in meeting
            .search_fields()
            .take_while(|(_, s)| transcript || *s != SearchSource::Transcript)
        {
            if source == SearchSource::Transcript
                && cutoff.is_some_and(|bound| (tier, source as u8, edits) >= bound)
                && matches.iter().all(Option::is_none)
            {
                return None;
            }
            for (start, word) in words(text) {
                self.lower.clear();
                if word.is_ascii() {
                    self.lower.push_str(word);
                    self.lower.make_ascii_lowercase();
                } else {
                    for lower in word.chars().flat_map(char::to_lowercase) {
                        self.lower
                            .push(if lower == '\u{3c2}' { '\u{3c3}' } else { lower });
                    }
                }
                for (target, slot) in best.iter().zip(&mut matches) {
                    if slot.is_none() && self.lower == *target {
                        *slot = Some(Found {
                            text,
                            source,
                            range: start..start + word.len(),
                        });
                    }
                }
            }
            if matches.iter().all(Option::is_some) {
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
            (tier, first.source as u8, edits),
            Candidate {
                meeting,
                source: first.source,
                text: first.text,
                snippet: super::first::Match::Forgiving(ranges),
            },
        ))
    }
}

pub(super) fn ranked<'a>(
    query: &str,
    meetings: impl Iterator<Item = &'a Meeting>,
    mut hits: Vec<Ranked>,
) -> impl Iterator<Item = SearchHit> {
    if let Some(mut matcher) = Matcher::new(query) {
        hits.extend(meetings.filter_map(|m| matcher.find(m, true)));
    }
    hits.sort_by_key(|h| h.0);
    hits.into_iter().map(|(_, hit)| hit)
}
