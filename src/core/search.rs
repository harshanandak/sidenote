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

/// Text as search compares it: lowercase, with each run of whitespace as one space.
pub fn normalize_search_text(text: &str) -> String {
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

pub(super) struct PreparedQuery {
    normalized: String,
    needle: Vec<char>,
    prefix: Vec<usize>,
}

impl PreparedQuery {
    pub(super) fn new(query: &str) -> Self {
        let normalized = normalize_search_text(query);
        let needle: Vec<char> = normalized.chars().collect();
        let prefix = kmp_prefix(&needle);
        Self {
            normalized,
            needle,
            prefix,
        }
    }

    pub(super) fn normalized(&self) -> &str {
        &self.normalized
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

    pub(super) fn matches_field(&self, text: &str) -> bool {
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
#[derive(Clone, Debug, Default)]
pub struct SearchText {
    text: String,
    words: Box<[Range<usize>]>,
    source_ends: [usize; 3],
}

impl From<String> for SearchText {
    fn from(text: String) -> Self {
        let mut normalized = String::with_capacity(text.len());
        for line in text.split('\n') {
            push_normalized_field(&mut normalized, line);
        }
        let end = normalized.len();
        Self::from_normalized(normalized, [end; 3])
    }
}

impl From<&str> for SearchText {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl SearchText {
    pub(super) fn from_normalized(text: String, source_ends: [usize; 3]) -> Self {
        let mut words: Vec<Range<usize>> = forgiving::words(&text)
            .map(|(start, word)| start..start + word.len())
            .collect();
        words.sort_unstable_by(|a, b| {
            text[a.clone()]
                .cmp(&text[b.clone()])
                .then_with(|| a.start.cmp(&b.start))
        });
        words.dedup_by(|b, a| text[a.clone()] == text[b.clone()]);
        Self {
            text,
            words: words.into_boxed_slice(),
            source_ends,
        }
    }

    pub fn contains(&self, query: &str) -> bool {
        self.contains_normalized(&normalize_search_text(query))
    }

    fn contains_normalized(&self, query: &str) -> bool {
        self.text.contains(query)
    }

    fn partial_tier(&self, query: &str) -> Option<u8> {
        let tier = forgiving::words(query)
            .map(|(_, term)| {
                let idx = self
                    .words
                    .partition_point(|range| &self.text[range.clone()] < term);
                match self.words.get(idx).map(|range| &self.text[range.clone()]) {
                    Some(word) if word == term => 0,
                    Some(word) if word.starts_with(term) => 1,
                    _ => 2,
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

    fn find_hit_in_fields<'a>(
        &'a self,
        prepared: &'a PreparedQuery,
        include_transcript: bool,
    ) -> Option<first::Candidate<'a>> {
        let (text, source) = self
            .search_fields()
            .take_while(|(_, source)| include_transcript || *source != SearchSource::Transcript)
            .find(|(text, _)| prepared.matches_field(text))?;
        Some(first::Candidate {
            meeting: self,
            source,
            text,
            snippet: first::Match::Exact(prepared),
        })
    }

    fn exact_hit(&self, prepared: &PreparedQuery, include_transcript: bool) -> Option<SearchHit> {
        if !self.search.contains_normalized(&prepared.normalized) {
            return None;
        }
        Some(
            self.find_hit_in_fields(prepared, include_transcript)?
                .finish(),
        )
    }

    pub fn search_hit(&self, query: &str) -> Option<SearchHit> {
        self.search_hit_filtered(query, true)
    }

    pub fn search_hit_filtered(&self, query: &str, include_transcript: bool) -> Option<SearchHit> {
        let prepared = PreparedQuery::new(query);
        self.exact_hit(&prepared, include_transcript).or_else(|| {
            Some(
                forgiving::Matcher::new(&prepared.normalized)?
                    .find(self, include_transcript)?
                    .1,
            )
        })
    }
}
pub fn search(meetings: &[Meeting], query: &str) -> Vec<SearchHit> {
    let prepared = PreparedQuery::new(query);
    let mut hits = Vec::new();
    let mut misses = Vec::new();
    let mut partials = Vec::new();
    for meeting in meetings {
        if let Some(hit) = meeting.exact_hit(&prepared, true) {
            if let Some(tier) = meeting.search.partial_tier(&prepared.normalized) {
                partials.push((first::partial_key(tier), hit));
            } else {
                hits.push(hit);
            }
        } else {
            misses.push(meeting);
        }
    }
    hits.extend(forgiving::ranked(
        &prepared.normalized,
        misses.into_iter(),
        partials,
    ));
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
    pub fn query(&self, query: &str) -> SearchQuery<'_> {
        let prepared = PreparedQuery::new(query);
        let required = required_grams(&prepared.normalized);
        SearchQuery {
            index: self,
            misses: Vec::new(),
            partials: Vec::new(),
            fallback: None,
            documents: 0..self.documents.len(),
            prepared,
            required,
        }
    }
}

pub struct SearchQuery<'a> {
    index: &'a SearchIndex,
    misses: Vec<usize>,
    partials: Vec<forgiving::Ranked>,
    fallback: Option<std::vec::IntoIter<SearchHit>>,
    documents: Range<usize>,
    prepared: PreparedQuery,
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
                    && !meeting.search.contains_normalized(&self.prepared.normalized))
            {
                return None;
            }
            let hit = meeting.find_hit_in_fields(&self.prepared, true)?.finish();
            self.misses.pop();
            if let Some(tier) = meeting.search.partial_tier(&self.prepared.normalized) {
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
            &self.prepared.normalized,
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
fn reference_search_words(text: &str) -> Vec<Range<usize>> {
    let mut distinct = std::collections::BTreeMap::new();
    for (start, word) in forgiving::words(text) {
        distinct.entry(word).or_insert(start..start + word.len());
    }
    distinct.into_values().collect()
}

#[cfg(test)]
fn reference_search_contains(search: &SearchText, query: &str) -> bool {
    for (_, term) in forgiving::words(query) {
        if !search
            .words
            .iter()
            .any(|range| search.text[range.clone()].contains(term))
        {
            return false;
        }
        if term == query {
            return true;
        }
    }
    search.text.contains(query)
}

#[cfg(test)]
fn reference_search_partial_tier(search: &SearchText, query: &str) -> Option<u8> {
    let tier = forgiving::words(query)
        .map(|(_, term)| {
            if search
                .words
                .iter()
                .any(|range| &search.text[range.clone()] == term)
            {
                0
            } else if search
                .words
                .iter()
                .any(|range| search.text[range.clone()].starts_with(term))
            {
                1
            } else {
                2
            }
        })
        .max()?;
    (tier > 0).then_some(tier)
}

#[cfg(test)]
fn sample_search_corpus() -> String {
    let mut body = String::with_capacity(60_000);
    for i in 0..3000 {
        body.push_str(&format!(
            "quarter milestone{i} budget planning roadmap_{} alpha beta\n",
            i % 400
        ));
    }
    normalize_search_text(&body)
}

#[test]
fn search_text_matches_btree_and_linear_reference() {
    let normalized = sample_search_corpus();
    let end = normalized.len();
    let expected_words = reference_search_words(&normalized);
    let fast = SearchText::from_normalized(normalized, [end; 3]);
    assert_eq!(&*fast.words, expected_words.as_slice());

    let ascii_queries = [
        "",
        "!!!",
        "budget",
        "budg",
        "udge",
        "milestone2999",
        "milestone299",
        "milestone9999",
        "roadmap_399",
        "budget planning",
        "budget\nplanning",
        "alpha!",
        "missingword",
    ];
    for q in ascii_queries {
        assert_eq!(
            fast.contains_normalized(q),
            reference_search_contains(&fast, q),
            "contains mismatch for {q:?}"
        );
        assert_eq!(
            fast.partial_tier(q),
            reference_search_partial_tier(&fast, q),
            "partial_tier mismatch for {q:?}"
        );
    }

    let unicode_body = concat!(
        "\u{130}stanbul i\u{307}stanbul \u{130}ZM\u{130}R ",
        "\u{39f}\u{394}\u{39f}\u{3a3} \u{3c3}\u{3a3}\u{3c2} \u{3bf}\u{3b4}\u{3cc}\u{3c2}\n",
        "\u{6771}\u{4eac} \u{4f1a}\u{8b70} \u{30d7}\u{30ed}\u{30b8}\u{30a7}\u{30af}\u{30c8}\n",
        "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940} \u{92c}\u{948}\u{920}\u{915}\u{964}\u{92f}\u{94b}\u{91c}\u{928}\u{93e} ",
        "\u{c24}\u{c46}\u{c32}\u{c41}\u{c17}\u{c41} \u{c38}\u{c2e}\u{c3e}\u{c35}\u{c47}\u{c36}\u{c02}\n",
        "\u{2014}alpha\u{2013} \u{201c}beta\u{201d} \u{2018}gamma\u{2019} (delta), epsilon. [zeta]; eta:theta/iota",
    );
    let unicode_norm = normalize_search_text(unicode_body);
    let unicode_end = unicode_norm.len();
    let expected_unicode = reference_search_words(&unicode_norm);
    let unicode_fast = SearchText::from_normalized(unicode_norm, [unicode_end; 3]);
    assert_eq!(&*unicode_fast.words, expected_unicode.as_slice());

    let unicode_queries = [
        "\u{130}stanbul",
        "i\u{307}stan",
        "stan",
        "\u{3bf}\u{3b4}\u{3cc}\u{3c2}",
        "\u{3c3}\u{3a3}\u{3c2}",
        "\u{3c2}",
        "\u{6771}\u{4eac}",
        "\u{4f1a}\u{8b70}",
        "\u{6771}\u{4eac} \u{4f1a}\u{8b70}",
        "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}",
        "\u{92c}\u{948}\u{920}\u{915}",
        "\u{92f}\u{94b}\u{91c}\u{928}\u{93e}",
        "\u{92c}\u{948}\u{920}\u{915}\u{964}\u{92f}\u{94b}\u{91c}\u{928}\u{93e}",
        "\u{c24}\u{c46}\u{c32}\u{c41}\u{c17}\u{c41}",
        "\u{c38}\u{c2e}\u{c3e}\u{c35}\u{c47}\u{c36}\u{c02}",
        "alpha",
        "alph",
        "beta",
        "gamma",
        "delta",
        "epsilon",
        "zeta",
        "eta",
        "theta",
        "iota",
        "\u{2014}alpha\u{2013}",
        "\u{201c}beta\u{201d}",
        "\u{2018}gamma\u{2019}",
        "(delta),",
        "eta:theta",
        "missing_\u{936}\u{92c}\u{94d}\u{926}",
    ];
    for raw in unicode_queries {
        let q = normalize_search_text(raw);
        assert_eq!(
            unicode_fast.contains_normalized(&q),
            reference_search_contains(&unicode_fast, &q),
            "unicode contains mismatch for {raw:?} ({q:?})"
        );
        assert_eq!(
            unicode_fast.partial_tier(&q),
            reference_search_partial_tier(&unicode_fast, &q),
            "unicode partial_tier mismatch for {raw:?} ({q:?})"
        );
    }
}

#[test]
#[ignore = "benchmark"]
fn measure_search_text() {
    use std::hint::black_box;

    let normalized = sample_search_corpus();
    let end = normalized.len();
    let expected_len = reference_search_words(&normalized).len();
    let fast = SearchText::from_normalized(normalized.clone(), [end; 3]);
    let queries = [
        "",
        "!!!",
        "budget",
        "budg",
        "udge",
        "milestone2999",
        "milestone299",
        "milestone9999",
        "roadmap_399",
        "budget planning",
        "budget\nplanning",
        "alpha!",
        "missingword",
    ];

    let before_build = std::time::Instant::now();
    for _ in 0..20 {
        let words = black_box(reference_search_words(black_box(&normalized)));
        assert_eq!(words.len(), expected_len);
    }
    let before_build_ms = before_build.elapsed().as_secs_f64() * 1000.0;

    let after_build = std::time::Instant::now();
    for _ in 0..20 {
        let built = black_box(SearchText::from_normalized(
            black_box(normalized.clone()),
            [end; 3],
        ));
        assert_eq!(built.words.len(), expected_len);
    }
    let after_build_ms = after_build.elapsed().as_secs_f64() * 1000.0;

    let before_query = std::time::Instant::now();
    for _ in 0..200 {
        for q in &queries {
            black_box(reference_search_contains(&fast, black_box(q)));
            black_box(reference_search_partial_tier(&fast, black_box(q)));
        }
    }
    let before_query_ms = before_query.elapsed().as_secs_f64() * 1000.0;

    let after_query = std::time::Instant::now();
    for _ in 0..200 {
        for q in &queries {
            black_box(fast.contains_normalized(black_box(q)));
            black_box(fast.partial_tier(black_box(q)));
        }
    }
    let after_query_ms = after_query.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "10WH search_text (3000 lines, ~3400 distinct words): build_20x before={before_build_ms:.2}ms after={after_build_ms:.2}ms; query_200x13 before={before_query_ms:.2}ms after={after_query_ms:.2}ms"
    );
}
