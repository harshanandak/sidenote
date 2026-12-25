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
#[derive(Clone, Debug)]
pub struct SearchHit {
    pub meeting_id: String,
    pub source: SearchSource,
    pub snippet: Snippet,
}
/// Case-insensitive matching with ranges in the original UTF-8 string.
pub fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    PreparedQuery::new(query).scan_ranges(text, false)
}

pub(super) fn push_normalized_field(out: &mut String, text: &str) {
    let mut started = false;
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space |= started;
            continue;
        }
        if !started {
            if !out.is_empty() {
                out.push('\n');
            }
            started = true;
        } else if std::mem::take(&mut space) {
            out.push(' ');
        }
        for lower in ch.to_lowercase() {
            out.push(if lower == '\u{3c2}' { '\u{3c3}' } else { lower });
        }
    }
}

fn normalize_search_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_normalized_field(&mut out, text);
    out
}

fn kmp_prefix(needle: &[char]) -> Vec<usize> {
    let n = needle.len();
    let mut prefix = vec![0; n];
    let mut matched = 0;
    for i in 1..n {
        while matched > 0 && needle[matched] != needle[i] {
            matched = prefix[matched - 1];
        }
        matched += usize::from(needle[matched] == needle[i]);
        prefix[i] = matched;
    }
    prefix
}

struct PreparedQuery {
    normalized: String,
    needle: Vec<char>,
    prefix: Vec<usize>,
}

impl PreparedQuery {
    fn new(query: &str) -> Self {
        let normalized = normalize_search_text(query);
        let needle: Vec<char> = normalized.chars().collect();
        let prefix = kmp_prefix(&needle);
        Self {
            normalized,
            needle,
            prefix,
        }
    }

    fn matches_ascii(&self, bytes: &[u8]) -> bool {
        let needle = self.normalized.as_bytes();
        let n = needle.len();
        let mut matched = 0;
        let mut started = false;
        let mut space = false;
        for &b in bytes {
            if matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
                space |= started;
                continue;
            }
            started = true;
            if std::mem::take(&mut space) {
                while matched > 0 && needle[matched] != b' ' {
                    matched = self.prefix[matched - 1];
                }
                matched += usize::from(needle[matched] == b' ');
            }
            let c = b.to_ascii_lowercase();
            while matched > 0 && needle[matched] != c {
                matched = self.prefix[matched - 1];
            }
            matched += usize::from(needle[matched] == c);
            if matched == n {
                return true;
            }
        }
        false
    }

    fn matches_field(&self, text: &str) -> bool {
        let n = self.needle.len();
        if n == 0 {
            return true;
        }
        if text.is_ascii() {
            if text.len() < self.normalized.len() || !self.normalized.is_ascii() {
                return false;
            }
            return self.matches_ascii(text.as_bytes());
        }
        let mut matched = 0;
        let mut started = false;
        let mut space = false;
        for ch in text.chars() {
            if ch.is_whitespace() {
                space |= started;
                continue;
            }
            started = true;
            if std::mem::take(&mut space) {
                while matched > 0 && self.needle[matched] != ' ' {
                    matched = self.prefix[matched - 1];
                }
                matched += usize::from(self.needle[matched] == ' ');
            }
            for lower in ch.to_lowercase() {
                let c = if lower == '\u{3c2}' { '\u{3c3}' } else { lower };
                while matched > 0 && self.needle[matched] != c {
                    matched = self.prefix[matched - 1];
                }
                matched += usize::from(self.needle[matched] == c);
                if matched == n {
                    return true;
                }
            }
        }
        false
    }

    /// Only the last query-length source offsets are needed, even when one
    /// source character expands to several lowercase characters.
    fn scan_ranges(&self, text: &str, snippet: bool) -> Vec<Range<usize>> {
        let n = self.needle.len();
        if n == 0 {
            return Vec::new();
        }
        let mut matched = 0;
        let mut starts = vec![0; n];
        let mut next = 0;
        let mut ranges = Vec::new();
        let mut limit = text.len();
        let mut started = false;
        let mut pending_space = None;
        for (at, ch) in text.char_indices() {
            if at >= limit {
                break;
            }
            if ch.is_whitespace() {
                if started && pending_space.is_none() {
                    pending_space = Some(at);
                }
                continue;
            }
            started = true;
            if let Some(space_at) = pending_space.take() {
                starts[next] = space_at;
                next = (next + 1) % n;
                while matched > 0 && self.needle[matched] != ' ' {
                    matched = self.prefix[matched - 1];
                }
                matched += usize::from(self.needle[matched] == ' ');
            }
            let end = at + ch.len_utf8();
            for lower in ch.to_lowercase() {
                let c = if lower == '\u{3c2}' { '\u{3c3}' } else { lower };
                starts[next] = at;
                next = (next + 1) % n;
                while matched > 0 && self.needle[matched] != c {
                    matched = self.prefix[matched - 1];
                }
                matched += usize::from(self.needle[matched] == c);
                if matched == n {
                    matched = 0;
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

    fn make_snippet(&self, text: &str) -> Snippet {
        snippet_with_ranges(text, self.scan_ranges(text, true))
    }
}

fn snippet_end(text: &str, end: usize) -> usize {
    text[end..]
        .char_indices()
        .nth(85)
        .map_or(text.len(), |(i, _)| end + i)
}
pub fn make_snippet(text: &str, query: &str) -> Snippet {
    PreparedQuery::new(query).make_snippet(text)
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
impl Meeting {
    fn search_fields(&self) -> impl Iterator<Item = (&str, SearchSource)> {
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

    fn find_hit_in_fields(
        &self,
        prepared: &PreparedQuery,
        include_transcript: bool,
    ) -> Option<SearchHit> {
        let (text, source) = self
            .search_fields()
            .filter(|(_, source)| include_transcript || *source != SearchSource::Transcript)
            .find(|(text, _)| prepared.matches_field(text))?;
        Some(SearchHit {
            meeting_id: self.id.clone(),
            source,
            snippet: prepared.make_snippet(text),
        })
    }

    fn search_hit_prepared(
        &self,
        prepared: &PreparedQuery,
        include_transcript: bool,
    ) -> Option<SearchHit> {
        if !self.search.contains(&prepared.normalized) {
            return None;
        }
        self.find_hit_in_fields(prepared, include_transcript)
    }

    pub fn search_hit(&self, query: &str) -> Option<SearchHit> {
        self.search_hit_filtered(query, true)
    }

    pub fn search_hit_filtered(&self, query: &str, include_transcript: bool) -> Option<SearchHit> {
        self.search_hit_prepared(&PreparedQuery::new(query), include_transcript)
    }
}
pub fn search(meetings: &[Meeting], query: &str) -> Vec<SearchHit> {
    let prepared = PreparedQuery::new(query);
    meetings
        .iter()
        .filter_map(|m| m.search_hit_prepared(&prepared, true))
        .collect()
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
                let bytes = meeting.search.as_bytes();
                for &byte in bytes {
                    let (word, bit) = unigram(byte);
                    short[word] |= bit;
                }
                for pair in bytes.windows(2) {
                    let (word, bit) = bigram(pair[0], pair[1]);
                    short[word] |= bit;
                }
                for (word, bit) in trigrams(&meeting.search) {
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

    /// Matches are computed as the iterator advances, in catalog order.
    pub fn query(&self, query: &str) -> SearchQuery<'_> {
        let prepared = PreparedQuery::new(query);
        let required = required_grams(&prepared.normalized);
        SearchQuery {
            index: self,
            documents: 0..self.documents.len(),
            prepared,
            required,
        }
    }
}

pub struct SearchQuery<'a> {
    index: &'a SearchIndex,
    documents: Range<usize>,
    prepared: PreparedQuery,
    required: Vec<(usize, u64)>,
}

impl SearchQuery<'_> {
    /// Returns up to `limit` hits and leaves later documents unvisited.
    pub fn first_hits(&mut self, limit: usize) -> Vec<SearchHit> {
        self.take(limit).collect()
    }
}

impl Iterator for SearchQuery<'_> {
    type Item = SearchHit;

    fn next(&mut self) -> Option<Self::Item> {
        self.documents.find_map(|document| {
            let meeting = &self.index.catalog[document];
            let document = &self.index.documents[document];
            let signature: &[u64] = if self.prepared.normalized.len() < 3 {
                &document.short
            } else {
                &document.long
            };
            if self
                .required
                .iter()
                .any(|&(word, bit)| signature[word] & bit == 0)
                // A unigram hit is exact for the cache. Hashed hits still need verification.
                || (self.prepared.normalized.len() >= 2
                    && !meeting.search.contains(&self.prepared.normalized))
            {
                return None;
            }
            meeting.find_hit_in_fields(&self.prepared, true)
        })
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
