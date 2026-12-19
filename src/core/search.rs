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
fn find_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    let needle_len = needle_lower.len();
    if needle_len == 0 {
        return Some(0);
    }
    if needle_len > haystack.len() {
        return None;
    }
    let first = needle_lower[0];
    if needle_len == 1 {
        return haystack
            .iter()
            .position(|byte| byte.to_ascii_lowercase() == first);
    }
    let last_idx = needle_len - 1;
    let last = needle_lower[last_idx];
    let middle = &needle_lower[1..last_idx];
    let limit = haystack.len() - needle_len;
    for index in 0..=limit {
        if haystack[index].to_ascii_lowercase() == first
            && haystack[index + last_idx].to_ascii_lowercase() == last
            && haystack[index + 1..index + last_idx].eq_ignore_ascii_case(middle)
        {
            return Some(index);
        }
    }
    None
}

fn ascii_snippet(text: &str, needle_lower: &[u8], first_at: usize) -> Snippet {
    let first_end = first_at + needle_lower.len();
    let start = first_at.saturating_sub(35);
    let end = (first_end + 85).min(text.len());
    let prefix = if start > 0 { "..." } else { "" };
    let suffix = if end < text.len() { "..." } else { "" };
    let mut snippet = String::with_capacity(prefix.len() + (end - start) + suffix.len());
    snippet.push_str(prefix);
    snippet.push_str(&text[start..end]);
    snippet.push_str(suffix);
    let mut matches = vec![first_at - start + prefix.len()..first_end - start + prefix.len()];
    let window = &text.as_bytes()[..end];
    let mut pos = first_end;
    while let Some(rel) = find_ascii_ci(&window[pos..], needle_lower) {
        let at = pos + rel;
        let match_end = at + needle_lower.len();
        matches.push(at - start + prefix.len()..match_end - start + prefix.len());
        pos = match_end;
    }
    Snippet {
        text: snippet,
        matches,
    }
}

/// Case-insensitive matching with ranges in the original UTF-8 string.
pub fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let query = super::knowledge_index::fold(query.trim());
    if query.is_empty() {
        return Vec::new();
    }
    if text.is_ascii() {
        if !query.is_ascii() {
            return Vec::new();
        }
        let haystack = text.as_bytes();
        let needle = query.as_bytes();
        let mut ranges = Vec::new();
        let mut pos = 0;
        while let Some(rel) = find_ascii_ci(&haystack[pos..], needle) {
            let at = pos + rel;
            let end = at + needle.len();
            ranges.push(at..end);
            pos = end;
        }
        return ranges;
    }
    let mut folded = String::with_capacity(text.len());
    let mut originals = Vec::with_capacity(text.len());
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
pub fn make_snippet(text: &str, query: &str) -> Snippet {
    if text.is_ascii() {
        let trimmed = query.trim();
        let needle = if trimmed.is_ascii() {
            trimmed.to_ascii_lowercase()
        } else {
            super::knowledge_index::fold(trimmed)
        };
        if needle.is_empty() || !needle.is_ascii() {
            return Snippet {
                text: text[..text.len().min(140)].to_owned(),
                matches: Vec::new(),
            };
        }
        return match find_ascii_ci(text.as_bytes(), needle.as_bytes()) {
            Some(first_at) => ascii_snippet(text, needle.as_bytes(), first_at),
            None => Snippet {
                text: text[..text.len().min(140)].to_owned(),
                matches: Vec::new(),
            },
        };
    }
    snippet_with_ranges(text, match_ranges(text, query))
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
    let end = text[first.end..]
        .char_indices()
        .nth(85)
        .map_or(text.len(), |(i, _)| first.end + i);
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
            .chain(std::iter::once((
                self.transcript_raw.as_str(),
                SearchSource::Transcript,
            )))
    }

    fn find_hit(&self, query: &str, lowercase: &str, ascii_query: bool) -> Option<SearchHit> {
        if lowercase.is_empty() {
            let (text, source) = self.search_fields().next()?;
            return Some(SearchHit {
                meeting_id: self.id.clone(),
                source,
                snippet: snippet_with_ranges(text, Vec::new()),
            });
        }
        let (source, snippet) = self.search_fields().find_map(|(text, source)| {
            if text.is_ascii() {
                if !ascii_query {
                    return None;
                }
                let first_at = find_ascii_ci(text.as_bytes(), lowercase.as_bytes())?;
                return Some((source, ascii_snippet(text, lowercase.as_bytes(), first_at)));
            }
            let lowered = text.to_lowercase();
            if !lowered.contains(lowercase) {
                return None;
            }
            let snippet = if text.eq_ignore_ascii_case(&lowered)
                && !lowercase.contains(['\u{3c2}', '\u{3c3}'])
            {
                let ranges = lowered
                    .match_indices(lowercase)
                    .map(|(start, hit)| start..start + hit.len())
                    .collect();
                snippet_with_ranges(text, ranges)
            } else {
                make_snippet(text, query)
            };
            Some((source, snippet))
        })?;
        Some(SearchHit {
            meeting_id: self.id.clone(),
            source,
            snippet,
        })
    }

    pub fn search_hit(&self, query: &str) -> Option<SearchHit> {
        let q = query.trim().to_lowercase();
        if !self.search.contains(&q) {
            return None;
        }
        self.find_hit(query, &q, q.is_ascii())
    }
}
pub fn search(meetings: &[Meeting], query: &str) -> Vec<SearchHit> {
    meetings
        .iter()
        .filter_map(|m| m.search_hit(query))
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

fn trigram(first: u8, second: u8, third: u8) -> (usize, u64) {
    let hash = (usize::from(first) * 251 + usize::from(second)) * 251 + usize::from(third);
    ((hash >> 6) & 127, 1 << (hash & 63))
}

fn required_grams(lowercase: &str) -> Vec<(usize, u64)> {
    match *lowercase.as_bytes() {
        [] => Vec::new(),
        [byte] => vec![unigram(byte)],
        [first, second] => vec![bigram(first, second)],
        _ => {
            let mut required: Vec<(usize, u64)> = Vec::new();
            for (word, bit) in trigrams(lowercase) {
                if let Some((_, mask)) = required.iter_mut().find(|(existing, _)| *existing == word)
                {
                    *mask |= bit;
                } else {
                    required.push((word, bit));
                }
            }
            required
        }
    }
}

// A hash collision only admits an extra candidate for the exact substring test.
fn trigrams(text: &str) -> impl Iterator<Item = (usize, u64)> + '_ {
    text.as_bytes()
        .windows(3)
        .map(|bytes| trigram(bytes[0], bytes[1], bytes[2]))
}

impl SearchIndex {
    pub fn from_meetings(catalog: Arc<Vec<Meeting>>, version: SearchIndexVersion) -> Self {
        let documents = catalog
            .iter()
            .map(|meeting| {
                let mut short = [0; UNIGRAM_WORDS + BIGRAM_WORDS];
                let mut long = [0; 128];
                let bytes = meeting.search.as_bytes();
                if let Some(&first) = bytes.first() {
                    let (word, bit) = unigram(first);
                    short[word] |= bit;
                }
                if bytes.len() >= 2 {
                    let (first, second) = (bytes[0], bytes[1]);
                    let (word, bit) = unigram(second);
                    short[word] |= bit;
                    let (word, bit) = bigram(first, second);
                    short[word] |= bit;
                }
                if bytes.len() >= 3 {
                    let mut prev2 = bytes[0];
                    let mut prev1 = bytes[1];
                    for &byte in &bytes[2..] {
                        let (word, bit) = unigram(byte);
                        short[word] |= bit;
                        let (word, bit) = bigram(prev1, byte);
                        short[word] |= bit;
                        let (word, bit) = trigram(prev2, prev1, byte);
                        long[word] |= bit;
                        prev2 = prev1;
                        prev1 = byte;
                    }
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
    pub fn query<'a>(&'a self, query: &'a str) -> SearchQuery<'a> {
        let lowercase = query.trim().to_lowercase();
        let ascii_query = lowercase.is_ascii();
        SearchQuery {
            index: self,
            documents: 0..self.documents.len(),
            query,
            required: required_grams(&lowercase),
            lowercase,
            ascii_query,
        }
    }
}

pub struct SearchQuery<'a> {
    index: &'a SearchIndex,
    documents: Range<usize>,
    query: &'a str,
    lowercase: String,
    ascii_query: bool,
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
            let signature: &[u64] = if self.lowercase.len() < 3 {
                &document.short
            } else {
                &document.long
            };
            if self
                .required
                .iter()
                .any(|&(word, mask)| signature[word] & mask != mask)
                || (self.lowercase.len() >= 2 && !meeting.search.contains(&self.lowercase))
            {
                return None;
            }
            meeting.find_hit(self.query, &self.lowercase, self.ascii_query)
        })
    }
}

#[cfg(test)]
mod index_tests;
pub mod worker;
