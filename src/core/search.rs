mod first;
pub use first::search_first;
mod forgiving;
use super::Meeting;
use std::ops::Range;
use std::sync::Arc;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub text: String,
    /// UTF-8 byte ranges into `text`, on character boundaries.
    pub matches: Vec<Range<usize>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchSource {
    Title,
    Summary,
    Notes,
    Transcript,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub meeting_id: String,
    pub source: SearchSource,
    pub snippet: Snippet,
}
/// Case-insensitive matching with ranges in the original UTF-8 string.
pub fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    scan_ranges(text, query, false)
}

/// Only the last query-length source offsets are needed, even when one
/// source character expands to several lowercase characters.
fn scan_ranges(text: &str, query: &str, snippet: bool) -> Vec<Range<usize>> {
    let needle: Vec<_> = super::knowledge_index::fold(query.trim()).chars().collect();
    let n = needle.len();
    if n == 0 {
        return Vec::new();
    }
    let mut prefix = vec![0; n];
    let mut matched = 0;
    for i in 1..n {
        while matched > 0 && needle[matched] != needle[i] {
            matched = prefix[matched - 1];
        }
        matched += usize::from(needle[matched] == needle[i]);
        prefix[i] = matched;
    }
    matched = 0;
    let mut starts = vec![0; n];
    let mut next = 0;
    let mut ranges = Vec::new();
    let mut limit = text.len();
    for (at, ch) in text.char_indices() {
        if at >= limit {
            break;
        }
        for lower in ch.to_lowercase() {
            let c = if lower == '\u{3c2}' { '\u{3c3}' } else { lower };
            starts[next] = at;
            next = (next + 1) % n;
            while matched > 0 && needle[matched] != c {
                matched = prefix[matched - 1];
            }
            matched += usize::from(needle[matched] == c);
            if matched == n {
                matched = 0;
                let end = at + ch.len_utf8();
                let range = starts[next]..end;
                if snippet && ranges.is_empty() {
                    limit = snippet_end(text, end);
                }
                if ranges.last() != Some(&range) {
                    ranges.push(range);
                }
            }
        }
    }
    ranges
}
fn snippet_end(text: &str, end: usize) -> usize {
    text[end..]
        .char_indices()
        .nth(85)
        .map_or(text.len(), |(i, _)| end + i)
}
pub fn make_snippet(text: &str, query: &str) -> Snippet {
    snippet_with_ranges(text, scan_ranges(text, query, true))
}
fn snippet_with_ranges(text: &str, ranges: Vec<Range<usize>>) -> Snippet {
    let Some(first) = ranges.first() else {
        return Snippet {
            text: text.chars().take(140).collect(),
            matches: Vec::new(),
        };
    };
    let start = text[..first.start]
        .char_indices()
        .rev()
        .nth(34)
        .map_or(0, |(i, _)| i);
    let end = snippet_end(text, first.end);
    let prefix = if start > 0 { "..." } else { "" };
    let snippet = format!(
        "{prefix}{}{}",
        &text[start..end],
        if end < text.len() { "..." } else { "" }
    );
    let matches = ranges
        .into_iter()
        .filter(|r| r.start >= start && r.end <= end)
        .map(|r| r.start - start + prefix.len()..r.end - start + prefix.len())
        .collect();
    Snippet {
        text: snippet,
        matches,
    }
}
#[derive(Clone, Debug, Default)]
pub struct SearchText {
    text: String,
    words: Box<[Range<usize>]>,
    pub(super) source_ends: [usize; 3],
}

impl From<String> for SearchText {
    fn from(text: String) -> Self {
        let mut distinct = std::collections::BTreeMap::new();
        for (start, word) in forgiving::words(&text) {
            distinct.entry(word).or_insert(start..start + word.len());
        }
        let words = distinct.into_values().collect();
        Self {
            source_ends: [text.len(); 3],
            text,
            words,
        }
    }
}

impl From<&str> for SearchText {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl SearchText {
    fn vocabulary(&self) -> impl Iterator<Item = &str> {
        self.words.iter().map(|range| &self.text[range.clone()])
    }

    pub fn contains(&self, query: &str) -> bool {
        for (_, term) in forgiving::words(query) {
            if !self.vocabulary().any(|word| word.contains(term)) {
                return false;
            }
            if term == query {
                return true;
            }
        }
        self.text.contains(query)
    }

    fn partial_tier(&self, query: &str) -> Option<u8> {
        let tier = forgiving::words(query)
            .map(|(_, term)| {
                if self.vocabulary().any(|word| word == term) {
                    0
                } else if self.vocabulary().any(|word| word.starts_with(term)) {
                    1
                } else {
                    2
                }
            })
            .max()?;
        (tier > 0).then_some(tier)
    }
}

#[cfg(test)]
thread_local! {
    static FIELD_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Meeting {
    fn search_fields(&self) -> impl Iterator<Item = (&str, SearchSource)> {
        #[cfg(test)]
        FIELD_WALKS.with(|count| count.set(count.get() + 1));
        std::iter::once((self.title.as_str(), SearchSource::Title))
            .chain(
                self.summary
                    .texts()
                    .map(|text| (text, SearchSource::Summary)),
            )
            .chain(std::iter::once((self.notes.as_str(), SearchSource::Notes)))
            .chain(
                self.lines
                    .iter()
                    .map(|line| (line.text.as_str(), SearchSource::Transcript)),
            )
            .chain(
                self.lines
                    .iter()
                    .map(|line| (line.who.as_str(), SearchSource::Transcript)),
            )
            .chain(std::iter::once((
                self.transcript_raw.as_str(),
                SearchSource::Transcript,
            )))
    }

    pub fn search_hit(&self, query: &str) -> Option<SearchHit> {
        self.search_hit_filtered(query, true)
    }

    pub fn search_hit_filtered(&self, query: &str, include_transcript: bool) -> Option<SearchHit> {
        let q = query.trim().to_lowercase();
        self.exact_hit(&q, include_transcript).or_else(|| {
            Some(
                forgiving::Matcher::new(&q)?
                    .find(self, include_transcript)?
                    .1,
            )
        })
    }

    fn exact_hit(&self, q: &str, include_transcript: bool) -> Option<SearchHit> {
        if include_transcript && !self.search.contains(q) {
            return None;
        }
        Some(self.exact_field(q, include_transcript)?.finish(q))
    }

    fn exact_field(&self, q: &str, include_transcript: bool) -> Option<first::Candidate<'_>> {
        let (text, source) = self
            .search_fields()
            .take_while(|(_, source)| include_transcript || *source != SearchSource::Transcript)
            .find(|(text, _)| text.to_lowercase().contains(q))?;
        Some(first::Candidate {
            meeting: self,
            source,
            text,
            ranges: None,
        })
    }
}
pub fn search(meetings: &[Meeting], query: &str) -> Vec<SearchHit> {
    let q = query.trim().to_lowercase();
    let mut hits = Vec::new();
    let mut misses = Vec::new();
    let mut partials = Vec::new();
    for meeting in meetings {
        if let Some(hit) = meeting.exact_hit(&q, true) {
            if let Some(tier) = meeting.search.partial_tier(&q) {
                partials.push((first::partial_key(tier), hit));
            } else {
                hits.push(hit);
            }
        } else {
            misses.push(meeting);
        }
    }
    hits.extend(forgiving::ranked(&q, misses.into_iter(), partials));
    hits
}

/// Identifies the catalog and mutation/visibility state captured by an index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchIndexVersion {
    pub catalog_epoch: u64,
    pub mutation_generation: u64,
    pub visibility_generation: u64,
}

/// Prefilter signatures for a shared, immutable catalog snapshot.
pub struct SearchIndex {
    version: SearchIndexVersion,
    catalog: Arc<Vec<Meeting>>,
    documents: Vec<DocumentGrams>,
}

const UNIGRAM_WORDS: usize = 4;
const BIGRAM_WORDS: usize = 64;

struct DocumentGrams {
    short: [u64; UNIGRAM_WORDS + BIGRAM_WORDS],
    long: [u64; 128],
}

fn unigram(byte: u8) -> (usize, u64) {
    let byte = usize::from(byte);
    (byte >> 6, 1 << (byte & 63))
}

fn bigram(first: u8, second: u8) -> (usize, u64) {
    let hash = usize::from(first) * 251 + usize::from(second);
    (
        UNIGRAM_WORDS + ((hash >> 6) & (BIGRAM_WORDS - 1)),
        1 << (hash & 63),
    )
}

fn required_grams(lowercase: &str) -> Vec<(usize, u64)> {
    match *lowercase.as_bytes() {
        [byte] => vec![unigram(byte)],
        [first, second] => vec![bigram(first, second)],
        _ => trigrams(lowercase).collect(),
    }
}

// A hash collision only admits an extra candidate for the exact substring test.
fn trigrams(text: &str) -> impl Iterator<Item = (usize, u64)> + '_ {
    text.as_bytes().windows(3).map(|bytes| {
        let hash =
            (usize::from(bytes[0]) * 251 + usize::from(bytes[1])) * 251 + usize::from(bytes[2]);
        ((hash >> 6) & 127, 1 << (hash & 63))
    })
}

impl SearchIndex {
    pub fn from_meetings(catalog: Arc<Vec<Meeting>>, version: SearchIndexVersion) -> Self {
        let documents = catalog
            .iter()
            .map(|meeting| {
                let mut short = [0; UNIGRAM_WORDS + BIGRAM_WORDS];
                let mut long = [0; 128];
                // Both signatures use the same lowercase cache as linear search.
                // Folding individual fields here could disagree with its Unicode casing.
                let bytes = meeting.search.text.as_bytes();
                for &byte in bytes {
                    let (word, bit) = unigram(byte);
                    short[word] |= bit;
                }
                for pair in bytes.windows(2) {
                    let (word, bit) = bigram(pair[0], pair[1]);
                    short[word] |= bit;
                }
                for (word, bit) in trigrams(&meeting.search.text) {
                    long[word] |= bit;
                }
                DocumentGrams { short, long }
            })
            .collect();
        Self {
            version,
            catalog,
            documents,
        }
    }

    pub fn version(&self) -> SearchIndexVersion {
        self.version
    }

    /// Matches are computed as the iterator advances, with catalog-order exact hits first.
    pub fn query<'a>(&'a self, query: &'a str) -> SearchQuery<'a> {
        let lowercase = query.trim().to_lowercase();
        SearchQuery {
            index: self,
            misses: Vec::new(),
            partials: Vec::new(),
            fallback: None,
            documents: 0..self.documents.len(),
            query,
            required: required_grams(&lowercase),
            lowercase,
        }
    }
}

pub struct SearchQuery<'a> {
    index: &'a SearchIndex,
    misses: Vec<usize>,
    partials: Vec<forgiving::Ranked>,
    fallback: Option<std::vec::IntoIter<SearchHit>>,
    documents: Range<usize>,
    query: &'a str,
    lowercase: String,
    required: Vec<(usize, u64)>,
}

impl SearchQuery<'_> {
    /// Stops early when enough exact hits are available.
    pub fn first_hits(&mut self, limit: usize) -> Vec<SearchHit> {
        self.take(limit).collect()
    }
}

impl Iterator for SearchQuery<'_> {
    type Item = SearchHit;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(hits) = &mut self.fallback {
            return hits.next();
        }
        let exact = self.documents.find_map(|document| {
            self.misses.push(document);
            let meeting = &self.index.catalog[document];
            let document = &self.index.documents[document];
            let signature: &[u64] = if self.lowercase.len() < 3 {
                &document.short
            } else {
                &document.long
            };
            if self.required.iter().any(|&(word, bit)| signature[word] & bit == 0)
                // A unigram hit is exact for the cache. Hashed hits still need verification.
                || (self.lowercase.len() >= 2 && !meeting.search.contains(&self.lowercase))
            {
                return None;
            }
            let (text, source, lowercase) =
                meeting.search_fields().find_map(|(text, source)| {
                    if text.len() < self.lowercase.len() && text.is_ascii() {
                        return None;
                    }
                    let lowercase = text.to_lowercase();
                    lowercase
                        .contains(&self.lowercase)
                        .then_some((text, source, lowercase))
                })?;
            // ASCII-only casing differences preserve byte offsets.
            let snippet = if !self.lowercase.is_empty() && text.eq_ignore_ascii_case(&lowercase) {
                let ranges = lowercase
                    .match_indices(&self.lowercase)
                    .map(|(start, hit)| start..start + hit.len());
                snippet_with_ranges(text, ranges.collect())
            } else {
                make_snippet(text, self.query)
            };
            self.misses.pop();
            let hit = SearchHit {
                meeting_id: meeting.id.clone(),
                source,
                snippet,
            };
            if let Some(tier) = meeting.search.partial_tier(&self.lowercase) {
                self.partials.push(((tier, 0, 0), hit));
                None
            } else {
                Some(hit)
            }
        });
        if exact.is_some() {
            return exact;
        }
        let mut hits = forgiving::ranked(
            &self.lowercase,
            self.misses.drain(..).map(|i| &self.index.catalog[i]),
            std::mem::take(&mut self.partials),
        )
        .collect::<Vec<_>>()
        .into_iter();
        let next = hits.next();
        self.fallback = Some(hits);
        next
    }
}

#[cfg(test)]
mod index_tests;
pub mod worker;

mod grouped;
pub use grouped::*;
#[cfg(test)]
mod grouped_tests;

#[test]
fn streaming_ranges_and_snippets_match_byte_map() {
    fn reference(text: &str, query: &str) -> Vec<Range<usize>> {
        let query = super::knowledge_index::fold(query.trim());
        if query.is_empty() {
            return Vec::new();
        }
        let mut folded = String::new();
        let mut originals = Vec::new();
        for (at, ch) in text.char_indices() {
            for lower in ch.to_lowercase() {
                folded.push(if lower == '\u{3c2}' { '\u{3c3}' } else { lower });
                originals.extend(std::iter::repeat_n(
                    at..at + ch.len_utf8(),
                    lower.len_utf8(),
                ));
            }
        }
        let mut ranges = Vec::new();
        for (at, found) in folded.match_indices(&query) {
            let range = originals[at].start..originals[at + found.len() - 1].end;
            if ranges.last() != Some(&range) {
                ranges.push(range);
            }
        }
        ranges
    }

    for text in [
        "\u{130}\u{130}i\u{307} \u{3c3}\u{3a3}\u{3c2} \u{1f600}".repeat(60),
        "aaaabababaaaa".repeat(80),
        "x".repeat(500) + "]",
    ] {
        for query in [
            "\u{130}",
            "i",
            "\u{307}",
            "i\u{307}",
            "\u{3c3}",
            "\u{3a3}\u{3c2}",
            "\u{1f600}",
            "aa",
            "aaba",
            "abab",
            "]",
            "  ",
            "missing",
        ] {
            let expected = reference(&text, query);
            assert_eq!(match_ranges(&text, query), expected);
            assert_eq!(
                make_snippet(&text, query),
                snippet_with_ranges(&text, expected)
            );
        }
    }
}

#[cfg(test)]
mod measure;
