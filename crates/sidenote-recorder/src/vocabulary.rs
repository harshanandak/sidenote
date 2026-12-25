//! Ported from Hex `src/dictation/vocabulary.rs` (@b39767204ab35f83eedd8cc7ea58f3f65ef8c56e, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//!
//! Shared vocabulary entries with optional "sounds like" spellings,
//! longest-match-first Unicode word-boundary replacement, and RFC-4180 CSV
//! import/export. Adapted to `std` + `serde` without Hex's globals, `regex`
//! dependency, or Teams four-column CSV dialect.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// Longest term or "sounds like" spelling, in characters.
pub const MAX_TERM_CHARS: usize = 64;
/// Most entries kept in a normalized vocabulary list.
pub const MAX_ENTRIES: usize = 500;
/// Most "sounds like" spellings kept per entry.
pub const MAX_SOUNDS_LIKE: usize = 16;
/// Most canonical terms passed to ASR biasing, first in list order.
pub const MAX_BIASED_TERMS: usize = 64;

/// A canonical vocabulary term and optional mis-transcription spellings.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(from = "SavedEntry", into = "SavedEntry")]
pub struct VocabularyEntry {
    pub term: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sounds_like: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum SavedEntry {
    Term(String),
    Entry {
        term: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sounds_like: Vec<String>,
    },
}

impl From<SavedEntry> for VocabularyEntry {
    fn from(saved: SavedEntry) -> Self {
        match saved {
            SavedEntry::Term(term) => Self {
                term,
                sounds_like: Vec::new(),
            },
            SavedEntry::Entry { term, sounds_like } => Self { term, sounds_like },
        }
    }
}

impl From<VocabularyEntry> for SavedEntry {
    fn from(entry: VocabularyEntry) -> Self {
        if entry.sounds_like.is_empty() {
            Self::Term(entry.term)
        } else {
            Self::Entry {
                term: entry.term,
                sounds_like: entry.sounds_like,
            }
        }
    }
}

fn clean_text(raw: &str) -> String {
    let s = raw.split(|c: char| c.is_control() || c.is_whitespace());
    let mut out = s.filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = out.char_indices().nth(MAX_TERM_CHARS) {
        out.truncate(end);
    }
    out.trim_end().to_owned()
}

fn fold_str(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// Normalizes entries in list order: strips control chars, collapses whitespace,
/// enforces [`MAX_TERM_CHARS`], [`MAX_ENTRIES`], and [`MAX_SOUNDS_LIKE`],
/// deduplicates terms case-insensitively while merging `sounds_like`, and drops
/// spellings equal to the term or already listed case-insensitively.
pub fn normalize_entries(
    entries: impl IntoIterator<Item = VocabularyEntry>,
) -> Vec<VocabularyEntry> {
    let (mut out, mut index_by_term) = (Vec::<VocabularyEntry>::new(), HashMap::new());
    for entry in entries {
        let term = clean_text(&entry.term);
        if term.is_empty() {
            continue;
        }
        let term_key = fold_str(&term);
        let idx = if let Some(&idx) = index_by_term.get(&term_key) {
            idx
        } else if out.len() >= MAX_ENTRIES {
            continue;
        } else {
            let idx = out.len();
            index_by_term.insert(term_key.clone(), idx);
            out.push(VocabularyEntry::from(SavedEntry::Term(term)));
            idx
        };
        let target = &mut out[idx];
        for raw_spelling in entry.sounds_like {
            if target.sounds_like.len() >= MAX_SOUNDS_LIKE {
                break;
            }
            let spelling = clean_text(&raw_spelling);
            let key = fold_str(&spelling);
            if !spelling.is_empty()
                && key != term_key
                && !target.sounds_like.iter().any(|s| fold_str(s) == key)
            {
                target.sounds_like.push(spelling);
            }
        }
    }
    out
}

/// Up to [`MAX_BIASED_TERMS`] unique canonical terms in list order for ASR biasing.
pub fn biased_terms(entries: &[VocabularyEntry]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if out.len() >= MAX_BIASED_TERMS {
            break;
        }
        let term = clean_text(&entry.term);
        if !term.is_empty() && seen.insert(fold_str(&term)) {
            out.push(term);
        }
    }
    out
}

struct Folded {
    text: String,
    boundaries: Vec<(usize, usize)>,
}

impl Folded {
    fn new(orig: &str) -> Self {
        let mut text = String::with_capacity(orig.len());
        let mut boundaries = Vec::with_capacity(orig.len() + 1);
        boundaries.push((0, 0));
        let mut pos = 0;
        for ch in orig.chars() {
            pos += ch.len_utf8();
            text.extend(ch.to_lowercase());
            boundaries.push((text.len(), pos));
        }
        Self { text, boundaries }
    }

    fn orig_span(&self, f_start: usize, f_end: usize) -> Option<(usize, usize)> {
        let b = &self.boundaries;
        let i = b.binary_search_by_key(&f_start, |&(f, _)| f).ok()?;
        let j = b[i + 1..].binary_search_by_key(&f_end, |&(f, _)| f).ok()?;
        Some((b[i].1, b[i + 1 + j].1))
    }
}

fn find_candidates(
    folded: &Folded,
    orig: &str,
    needle: &str,
    rule: usize,
    out: &mut Vec<(usize, usize, usize)>,
) {
    let mut from = 0;
    while let Some(rel) = folded.text[from..].find(needle) {
        let f_start = from + rel;
        let f_end = f_start + needle.len();
        if let Some((s, e)) = folded.orig_span(f_start, f_end).filter(|&(s, e)| {
            !orig[..s].chars().next_back().is_some_and(is_word_char)
                && !orig[e..].chars().next().is_some_and(is_word_char)
        }) {
            out.push((s, e, rule));
        }
        from = f_start
            + folded.text[f_start..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
    }
}

fn is_word_char(ch: char) -> bool {
    is_space_delimited_script(ch)
        && (ch.is_alphanumeric()
            || ch == '_'
            || matches!(
                ch as u32,
                0x0300..=0x036F | 0x0591..=0x05BD | 0x064B..=0x065F | 0x0900..=0x0903
                | 0x093A..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963 | 0x0981..=0x09CD
                | 0x0A01..=0x0A75 | 0x0A81..=0x0ACD | 0x0B01..=0x0B63 | 0x0B82..=0x0BCD
                | 0x0C00..=0x0C04 | 0x0C3E..=0x0C56 | 0x0C62..=0x0C63 | 0x0C81..=0x0CD6
                | 0x0D00..=0x0D63 | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
                | 0xFE20..=0xFE2F
            ))
}

/// Returns `false` for scripts without word spaces (Thai, Lao, Tibetan, Myanmar,
/// Hangul, Khmer, Hiragana, Katakana, CJK) so adjacent terms still match.
fn is_space_delimited_script(ch: char) -> bool {
    !matches!(
        ch as u32,
        0x0E00..=0x0E7F | 0x0E80..=0x0EFF | 0x0F00..=0x0FFF | 0x1000..=0x109F
        | 0x1100..=0x11FF | 0x1780..=0x17FF | 0x3040..=0x309F | 0x30A0..=0x30FF
        | 0x3130..=0x318F | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xA960..=0xA97F | 0xAA60..=0xAA7F | 0xAC00..=0xD7AF | 0xD7B0..=0xD7FF
        | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x2EBEF | 0x30000..=0x323AF
    )
}

/// Replaces `sounds_like` phrases with `entry.term` in one deterministic pass:
/// longest match first, case-insensitive, Unicode word-boundary safe, and
/// non-recursive. Canonical terms are protected from shorter spellings.
pub fn apply_corrections(text: &str, entries: &[VocabularyEntry]) -> String {
    if text.is_empty() || entries.is_empty() {
        return text.to_string();
    }
    let (mut rules, mut replacements) = (Vec::new(), Vec::new());
    for entry in entries {
        let term = clean_text(&entry.term);
        if term.is_empty() {
            continue;
        }
        let term_key = fold_str(&term);
        rules.push((term_key.clone(), None));
        for raw in &entry.sounds_like {
            let needle = fold_str(&clean_text(raw));
            if !needle.is_empty() && needle != term_key {
                replacements.push((needle, Some(term.clone())));
            }
        }
    }
    if replacements.is_empty() {
        return text.to_string();
    }
    rules.append(&mut replacements);

    let folded = Folded::new(text);
    let mut candidates = Vec::new();
    for (idx, (needle, _)) in rules.iter().enumerate() {
        find_candidates(&folded, text, needle, idx, &mut candidates);
    }
    if candidates.is_empty() {
        return text.to_string();
    }
    candidates.sort_by_key(|&(s, e, r)| (std::cmp::Reverse(e - s), s, r));

    let mut selected: BTreeMap<usize, (usize, Option<&str>)> = BTreeMap::new();
    for (s, e, rule) in candidates {
        let overlaps = selected
            .range(..=s)
            .next_back()
            .is_some_and(|(_, &(end, _))| end > s)
            || selected.range(s..e).next().is_some();
        if !overlaps {
            selected.insert(s, (e, rules[rule].1.as_deref()));
        }
    }

    let (mut output, mut cursor) = (String::with_capacity(text.len()), 0);
    for (start, (end, replacement)) in selected {
        output.push_str(&text[cursor..start]);
        output.push_str(replacement.unwrap_or(&text[start..end]));
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    output
}

fn split_sounds_like(field: &str) -> Vec<String> {
    let (mut out, mut cur, mut chars) = (Vec::new(), String::new(), field.chars());
    while let Some(ch) = chars.next() {
        match (ch, (ch == '\\').then(|| chars.next()).flatten()) {
            ('\\', Some(c @ ('\\' | ';'))) => cur.push(c),
            ('\\', Some(other)) => cur.extend(['\\', other]),
            (';', _) => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out
}

/// Formats `entries` as RFC-4180 `term,sounds_like` CSV with `\`-escaped `;` aliases.
pub fn to_csv(entries: &[VocabularyEntry]) -> String {
    let mut csv = String::from("term,sounds_like\n");
    for entry in entries {
        let joined = entry
            .sounds_like
            .iter()
            .map(|s| s.replace('\\', "\\\\").replace(';', "\\;"))
            .collect::<Vec<_>>()
            .join(";");
        for (i, val) in [entry.term.as_str(), joined.as_str()]
            .into_iter()
            .enumerate()
        {
            if i == 1 {
                csv.push(',');
            }
            if val.contains([',', '"', '\r', '\n']) {
                csv.push('"');
                csv.push_str(&val.replace('"', "\"\""));
                csv.push('"');
            } else {
                csv.push_str(val);
            }
        }
        csv.push('\n');
    }
    csv
}

/// Parses RFC-4180 `term,sounds_like` CSV (`\`-escaped `;` aliases), skipping
/// an optional UTF-8 BOM, blank rows, and a leading header row, then normalizes.
pub fn from_csv(csv: &str) -> Vec<VocabularyEntry> {
    let text = csv.strip_prefix('\u{feff}').unwrap_or(csv);
    let mut entries = Vec::new();
    let mut check_header = true;
    for fields in parse_csv_records(text) {
        if fields.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        let first = fields.first().map_or("", String::as_str).trim();
        if check_header {
            check_header = false;
            let h0 =
                first.eq_ignore_ascii_case("term") || first.eq_ignore_ascii_case("term (required)");
            let h1 = fields.len() == 2
                && matches!(
                    fields[1].trim().to_ascii_lowercase().as_str(),
                    "sounds_like" | "sounds like" | "aliases" | "misheard_as" | "misheard as"
                );
            if h0 && h1 {
                continue;
            }
        }
        if first.is_empty() {
            continue;
        }
        let sounds_like = fields
            .get(1)
            .map_or_else(Vec::new, |f| split_sounds_like(f));
        entries.push(VocabularyEntry {
            term: first.to_owned(),
            sounds_like,
        });
    }
    normalize_entries(entries)
}

fn parse_csv_records(text: &str) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let finish = |records: &mut Vec<Vec<String>>, record: &mut Vec<String>, field: &mut String| {
        record.push(std::mem::take(field));
        records.push(std::mem::take(record));
    };
    while let Some(ch) = chars.next() {
        if quoted {
            match ch {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                other => field.push(other),
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() => quoted = true,
            ',' => record.push(std::mem::take(&mut field)),
            '\r' | '\n' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                finish(&mut records, &mut record, &mut field);
            }
            other => field.push(other),
        }
    }
    if !field.is_empty() || !record.is_empty() {
        finish(&mut records, &mut record, &mut field);
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(term: &str, sounds_like: &[&str]) -> VocabularyEntry {
        VocabularyEntry {
            term: term.to_string(),
            sounds_like: sounds_like.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn serde_round_trips_plain_strings_and_structured_entries() {
        let input = r#"["Acme", {"term": "Sidenote", "sounds_like": ["side note", "cyde note"]}, {"term": "Rune"}]"#;
        let parsed: Vec<VocabularyEntry> = serde_json::from_str(input).unwrap();
        assert_eq!(
            parsed,
            vec![
                entry("Acme", &[]),
                entry("Sidenote", &["side note", "cyde note"]),
                entry("Rune", &[]),
            ]
        );
        let serialized = serde_json::to_string(&parsed).unwrap();
        assert_eq!(
            serialized,
            r#"["Acme",{"term":"Sidenote","sounds_like":["side note","cyde note"]},"Rune"]"#
        );
        let reparsed: Vec<VocabularyEntry> = serde_json::from_str(&serialized).unwrap();
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn normalize_trims_deduplicates_merges_and_enforces_caps() {
        let normalized = normalize_entries([
            entry("  Acme\n Corp  ", &["akme corp", "ACME CORP", "  "]),
            entry("acme corp", &["Akme Corp", "ack-me"]),
            entry("   \t\n ", &["ignored"]),
            entry(
                "Long",
                &[
                    &"a".repeat(100),
                    "s1",
                    "s2",
                    "s3",
                    "s4",
                    "s5",
                    "s6",
                    "s7",
                    "s8",
                    "s9",
                    "s10",
                    "s11",
                    "s12",
                    "s13",
                    "s14",
                    "s15",
                    "s16",
                ],
            ),
        ]);
        assert_eq!(normalized[0], entry("Acme Corp", &["akme corp", "ack-me"]));
        assert_eq!(normalized[1].sounds_like.len(), MAX_SOUNDS_LIKE);
        assert_eq!(normalized[1].sounds_like[0].chars().count(), MAX_TERM_CHARS);
        assert_eq!(normalized.len(), 2);

        let many: Vec<VocabularyEntry> = (0..MAX_ENTRIES + 25)
            .map(|i| entry(&format!("Term{i}"), &[]))
            .collect();
        let capped = normalize_entries(many);
        assert_eq!(capped.len(), MAX_ENTRIES);
        assert_eq!(biased_terms(&capped).len(), MAX_BIASED_TERMS);
        assert_eq!(biased_terms(&capped)[0], "Term0");
    }

    #[test]
    fn normalize_merges_duplicates_even_when_at_max_entries() {
        let mut many: Vec<VocabularyEntry> = (0..MAX_ENTRIES)
            .map(|i| entry(&format!("Term{i}"), &[]))
            .collect();
        many.push(entry("term0", &["t-zero"]));
        many.push(entry("OverflowTerm", &["ignored"]));
        let normalized = normalize_entries(many);
        assert_eq!(normalized.len(), MAX_ENTRIES);
        assert_eq!(normalized[0], entry("Term0", &["t-zero"]));
    }

    #[test]
    fn biased_terms_preserves_order_and_deduplicates_case_insensitively() {
        let terms = biased_terms(&[
            entry("  ", &[]),
            entry("Alpha", &["alfa"]),
            entry("ALPHA", &[]),
            entry("Beta", &[]),
        ]);
        assert_eq!(terms, vec!["Alpha", "Beta"]);
    }

    #[test]
    fn corrections_respect_word_boundaries_punctuation_and_longest_match() {
        let entries = vec![
            entry("OpenCode", &["open code"]),
            entry("OpenCode Studio", &["open code studio"]),
            entry("Next.js", &["next"]),
            entry("café au lait", &["cafe au lait"]),
            entry("Über", &["uber"]),
            entry("Note", &["noot"]),
        ];
        let input = "OPEN CODE, open code studio! Use next with Next.js; cafe au lait and UBER. \
                     reopen code, open codes, ubercool, side_noot, noot_ing.";
        assert_eq!(
            apply_corrections(input, &entries),
            "OpenCode, OpenCode Studio! Use Next.js with Next.js; café au lait and Über. \
             reopen code, open codes, ubercool, side_noot, noot_ing."
        );
    }

    #[test]
    fn corrections_are_non_recursive_and_protect_canonical_terms() {
        let swap = vec![entry("Alpha", &["beta"]), entry("Beta", &["alpha"])];
        assert_eq!(apply_corrections("alpha and beta", &swap), "alpha and beta");

        let grow = vec![entry("foo bar", &["foo"])];
        assert_eq!(apply_corrections("foo once", &grow), "foo bar once");

        let cycle = vec![
            entry("First Term", &["second"]),
            entry("Second Term", &["first term"]),
        ];
        assert_eq!(
            apply_corrections("second and first term", &cycle),
            "First Term and first term"
        );
    }

    #[test]
    fn corrections_handle_multibyte_utf8_and_unspaced_scripts_without_panicking() {
        let entries = vec![
            entry("Istanbul", &["i\u{0307}stanbul"]),
            entry("Issue", &["ishu"]),
            entry("café", &["cafe"]),
        ];
        assert_eq!(
            apply_corrections("İSTANBUL café cafe 这个ishu很重要", &entries),
            "Istanbul café café 这个Issue很重要"
        );
        let i_entry = vec![entry("Eye", &["i"])];
        assert_eq!(
            apply_corrections("İsland and i.", &i_entry),
            "İsland and Eye."
        );
    }

    #[test]
    fn corrections_treat_combining_marks_as_word_chars() {
        let entries = vec![entry("Coffee", &["cafe"])];
        assert_eq!(
            apply_corrections("cafe\u{0301}teria and cafe.", &entries),
            "cafe\u{0301}teria and Coffee."
        );
    }

    #[test]
    fn corrections_discover_overlapping_candidates_after_protected_match() {
        let entries = vec![entry("keep a", &[]), entry("X", &["a a"])];
        assert_eq!(apply_corrections("keep a a a", &entries), "keep a X");
    }

    #[test]
    fn csv_round_trips_semicolons_and_backslashes_in_aliases() {
        let entries = vec![
            entry("Acme", &["ack; me", "a\\b", "end\\", "x\\;y"]),
            entry("Quoted", &["a, \"b\"; c\\d"]),
        ];
        let csv = to_csv(&entries);
        assert_eq!(from_csv(&csv), entries);
    }

    #[test]
    fn csv_round_trips_commas_quotes_semicolons_and_headers() {
        let entries = vec![
            entry("Acme, Inc.", &["akme, inc", "say \"hi\""]),
            entry("Sidenote", &["side note", "cyde note"]),
            entry("Solo", &[]),
        ];
        let csv = to_csv(&entries);
        assert!(csv.starts_with("term,sounds_like\n"));
        assert_eq!(from_csv(&csv), entries);

        let with_bom_and_blanks = "\u{feff}Term (required),Sounds like\r\n\
                                   \r\n\
                                   ,orphan\r\n\
                                   Rune,roon;ruin\r\n\
                                   Term,not a header\r\n";
        assert_eq!(
            from_csv(with_bom_and_blanks),
            vec![
                entry("Rune", &["roon", "ruin"]),
                entry("Term", &["not a header"]),
            ]
        );
    }

    #[test]
    fn corrections_fold_greek_final_sigma_consistently() {
        assert_eq!(
            apply_corrections("ΟΣ", &[entry("Target", &["ΟΣ"])]),
            "Target"
        );
        assert_eq!(
            normalize_entries([entry("Target", &["ΟΣ", "\u{03BF}\u{03C3}"])]),
            vec![entry("Target", &["ΟΣ"])]
        );
    }

    #[test]
    fn csv_keeps_term_row_when_second_column_is_not_header() {
        assert_eq!(
            from_csv("Term,turm\nAcme,akme\n"),
            vec![entry("Term", &["turm"]), entry("Acme", &["akme"])]
        );
    }

    #[test]
    fn corrections_protect_bengali_virama_boundary() {
        assert_eq!(
            apply_corrections("ক\u{09CD}ত ক.", &[entry("X", &["ক"])]),
            "ক\u{09CD}ত X."
        );
    }
}
