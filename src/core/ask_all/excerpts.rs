//! Picks the few transcript lines that match a question, for the Ask-all prompt.
use super::{Message, TranscriptSlot, safe_id};
use crate::core::{knowledge_index::fold, seconds};
use chrono::NaiveDate;
use regex::Regex;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

/// The most the block of lines adds: its tags, guide sentences, titles and lines together.
pub(super) const MAX_CHARS: usize = 4_096;
pub(super) const MAX_BYTES: usize = 16 * 1_024;
/// The part of that kept for the tags, the guide sentences and the gaps between meetings.
pub(super) const GUIDE_ROOM: usize = 512;
const MAX_HITS: usize = 6;
const MEETING_HITS: usize = 2;
const LINE_CHARS: usize = 1_000;
const MAX_TERMS: usize = 32;
const TITLE_CHARS: usize = 120;

const FILLERS: &[&str] = &[
    "a", "about", "an", "and", "any", "are", "at", "be", "been", "by", "can", "could", "did", "do",
    "does", "for", "from", "had", "has", "have", "he", "her", "his", "how", "i", "in", "is", "it",
    "its", "me", "my", "of", "on", "or", "our", "she", "should", "tell", "that", "the", "their",
    "there", "these", "they", "this", "those", "to", "us", "was", "we", "were", "what", "when",
    "where", "which", "who", "whom", "whose", "why", "will", "with", "would", "you", "your",
];

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").expect("word pattern"));
static DAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}").expect("day pattern"));

/// The lines of each meeting, under its title, by its place in the context.
#[derive(Default)]
pub(super) struct Excerpts {
    pub(super) sections: BTreeMap<usize, String>,
    /// Some matching lines had no time to cite, so they were left out.
    pub(super) untimed: bool,
    pub(super) included: usize,
    pub(super) times: std::collections::HashMap<String, HashSet<u64>>,
}

/// Words with their combining marks, so Hindi and Telugu words stay whole.
fn words(folded: &str) -> impl Iterator<Item = &str> {
    WORD.find_iter(folded)
        .flat_map(|word| word.as_str().split('_'))
        .filter(|word| !word.is_empty())
}

/// The word, and what it may be an English inflection of when it is long enough to tell.
fn bases(word: &str) -> Vec<String> {
    let mut out = vec![word.to_owned()];
    if word.len() < 5 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return out;
    }
    for suffix in ["s", "es", "ed", "ing"] {
        let Some(stem) = word.strip_suffix(suffix) else {
            continue;
        };
        if stem.len() < 3 || (suffix == "s" && stem.ends_with('s')) {
            continue;
        }
        out.push(stem.to_owned());
        if matches!(suffix, "ed" | "ing") {
            out.push(format!("{stem}e"));
            let bytes = stem.as_bytes();
            if bytes[bytes.len() - 1] == bytes[bytes.len() - 2] {
                out.push(stem[..stem.len() - 1].to_owned());
            }
        }
    }
    out
}

struct Term {
    bases: Vec<String>,
    /// How every word that matches this term begins.
    root: String,
}

impl Term {
    fn new(word: &str) -> Self {
        let bases = bases(word);
        let shortest = bases
            .iter()
            .map(String::as_str)
            .min_by_key(|base| base.len())
            .unwrap_or(word);
        let root = shortest.strip_suffix('e').unwrap_or(shortest).to_owned();
        Self { bases, root }
    }

    fn matches(&self, word: &str) -> bool {
        word.starts_with(self.root.as_str())
            && bases(word).iter().any(|base| self.bases.contains(base))
    }
}

/// Which terms, and which neighbouring pairs of terms, a line has. One bit each.
#[derive(Clone, Copy, Default)]
struct Matched {
    terms: u32,
    pairs: u32,
}

fn has(bits: u32, index: usize) -> bool {
    (bits >> index) & 1 == 1
}

struct Question {
    days: Vec<NaiveDate>,
    terms: Vec<Term>,
    pairs: Vec<(usize, usize)>,
}

impl Question {
    fn new(text: &str) -> Self {
        let days = DAY
            .find_iter(text)
            .filter_map(|day| NaiveDate::parse_from_str(day.as_str(), "%Y-%m-%d").ok())
            .collect();
        let rest = fold(&DAY.replace_all(text, " "));
        let mut terms: Vec<Term> = Vec::new();
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        let mut last = None;
        for word in words(&rest) {
            let lone_letter = word.len() == 1 && !word.as_bytes()[0].is_ascii_digit();
            if lone_letter || FILLERS.contains(&word) {
                continue;
            }
            let known = terms.iter().position(|term| term.bases[0] == word);
            if known.is_none() && terms.len() == MAX_TERMS {
                break;
            }
            let index = known.unwrap_or_else(|| {
                terms.push(Term::new(word));
                terms.len() - 1
            });
            if let Some(last) = last
                && pairs.len() < MAX_TERMS
                && !pairs.contains(&(last, index))
            {
                pairs.push((last, index));
            }
            last = Some(index);
        }
        Self { days, terms, pairs }
    }

    fn read<'a>(&self, spoken: impl Iterator<Item = &'a str>) -> Matched {
        let mut matched = Matched::default();
        let mut last = None;
        for word in spoken {
            let found = self.terms.iter().position(|term| term.matches(word));
            if let Some(index) = found {
                matched.terms |= 1u32 << index;
                if let Some(last) = last
                    && let Some(pair) = self.pairs.iter().position(|pair| *pair == (last, index))
                {
                    matched.pairs |= 1u32 << pair;
                }
            }
            last = found;
        }
        matched
    }

    /// Rare terms count for more, and a pair said together adds half its weaker term.
    fn score(&self, matched: Matched, weights: &[f64]) -> f64 {
        let mut score = 0.0;
        for (index, weight) in weights.iter().enumerate() {
            if has(matched.terms, index) {
                score += weight;
            }
        }
        for (index, &(a, b)) in self.pairs.iter().enumerate() {
            if has(matched.pairs, index) {
                score += weights[a].min(weights[b]) / 2.0;
            }
        }
        score
    }
}

/// The start in seconds, the speaker and the words of `[hh:mm:ss] Who (Language): text`.
fn parse(line: &str) -> Option<(u64, &str, &str)> {
    let (stamp, rest) = line.strip_prefix('[')?.split_once("] ")?;
    let (head, text) = rest.split_once("):")?;
    let (who, _) = head.split_once(" (")?;
    if who.contains(char::is_whitespace) {
        return None;
    }
    Some((seconds(stamp)?, who, text))
}

fn lines(slot: &TranscriptSlot) -> impl Iterator<Item = &str> {
    slot.resolved
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
}

/// Calls `each` with every line that has a term, and returns how many lines there are.
fn scan<'a>(
    source: impl Iterator<Item = &'a str>,
    question: &Question,
    mut each: impl FnMut(usize, &'a str, Option<u64>, Matched),
) -> usize {
    let mut total = 0;
    for (index, raw) in source.enumerate() {
        total += 1;
        let folded = fold(raw);
        if !question
            .terms
            .iter()
            .any(|term| folded.contains(term.root.as_str()))
        {
            continue;
        }
        let parsed = parse(&folded);
        let (who, text) = parsed.map_or(("", folded.as_str()), |(_, who, text)| (who, text));
        let matched = question.read(words(who).chain(words(text)));
        if matched.terms != 0 {
            each(index, raw, parsed.map(|(at, _, _)| at), matched);
        }
    }
    total
}

struct Hit<'a> {
    slot: usize,
    line: usize,
    at: u64,
    raw: &'a str,
    score: f64,
}

impl Hit<'_> {
    fn said(&self) -> &str {
        self.raw.split_once("] ").map_or(self.raw, |(_, said)| said)
    }

    /// Best first; then the newer meeting; then the later line, which may correct an earlier one.
    fn rank(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then(self.slot.cmp(&other.slot))
            .then(other.at.cmp(&self.at))
            .then(other.line.cmp(&self.line))
    }
}

/// Text people wrote or said, kept on one line and unable to open or close a tag.
fn plain(text: &str) -> String {
    let one_line = text.replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    );
    one_line.replace('<', "&lt;")
}

struct Page<'a> {
    slots: &'a [TranscriptSlot],
    titles: BTreeMap<usize, String>,
    rows: BTreeMap<(usize, usize), (String, Option<u64>)>,
    chars: usize,
    bytes: usize,
}

impl Page<'_> {
    fn take(&mut self, text: &str) -> bool {
        let chars = self.chars + text.chars().count();
        let bytes = self.bytes + text.len();
        let fits = chars <= MAX_CHARS && bytes <= MAX_BYTES;
        if fits {
            (self.chars, self.bytes) = (chars, bytes);
        }
        fits
    }

    /// Adds a line with its citation, unless it is there already or does not fit.
    fn add(&mut self, slot: usize, line: usize, at: u64, passage: Option<&str>) {
        if self.rows.contains_key(&(slot, line)) {
            return;
        }
        let (hours, minutes, secs) = (at / 3600, at / 60 % 60, at % 60);
        let stamp = if hours == 0 {
            format!("{minutes:02}:{secs:02}")
        } else {
            format!("{hours:02}:{minutes:02}:{secs:02}")
        };
        let text = passage.unwrap_or("(a matching line at this time is too long to include)");
        let row = format!("[[{}@{stamp}]] {}\n", self.slots[slot].id, plain(text));
        if self.take(&row) {
            self.rows.insert(
                (slot, line),
                (row, passage.and_then(super::inline::start_ms)),
            );
        }
    }

    fn title(&mut self, slot: usize) {
        if self.titles.contains_key(&slot) {
            return;
        }
        let title: String = self.slots[slot].title.chars().take(TITLE_CHARS).collect();
        let title = format!("Meeting: {}\n", plain(&title));
        if self.take(&title) {
            self.titles.insert(slot, title);
        }
    }
}

fn fits(line: &str) -> bool {
    line.chars().nth(LINE_CHARS).is_none()
}

/// The lines that best match the last question, with the lines around them where there is room.
/// Known-stale transcripts and meetings in `suppressed` (as `safe_id`s) are never read.
pub(super) fn select(
    slots: &[TranscriptSlot],
    messages: &[Message],
    suppressed: &HashSet<String>,
) -> Excerpts {
    let mut out = Excerpts::default();
    let Some(asked) = messages.iter().rev().find(|m| m.role == "user") else {
        return out;
    };
    let question = Question::new(&asked.text);
    if question.terms.is_empty() {
        return out;
    }
    let open: Vec<(usize, &TranscriptSlot)> = slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.fresh && !suppressed.contains(&safe_id(&slot.id)))
        .collect();

    let mut total = 0;
    let mut seen = vec![0usize; question.terms.len()];
    for &(_, slot) in &open {
        total += scan(lines(slot), &question, |_, _, at, matched| {
            if at.is_none() {
                out.untimed = true;
                return;
            }
            for (index, count) in seen.iter_mut().enumerate() {
                *count += usize::from(has(matched.terms, index));
            }
        });
    }
    let weights: Vec<f64> = seen
        .iter()
        .map(|&count| (1.0 + total as f64 / count.max(1) as f64).ln())
        .collect();

    let mut hits: Vec<Hit> = Vec::new();
    for &(index, slot) in &open {
        let named_day = slot.day.is_some_and(|day| question.days.contains(&day));
        let boost = if named_day { 2.0 } else { 1.0 };
        let mut best: Vec<Hit> = Vec::with_capacity(MEETING_HITS + 1);
        scan(lines(slot), &question, |line, raw, at, matched| {
            let Some(at) = at else { return };
            let hit = Hit {
                slot: index,
                line,
                at,
                raw,
                score: question.score(matched, &weights) * boost,
            };
            best.retain(|kept| kept.said() != hit.said());
            best.push(hit);
            best.sort_by(|a, b| a.rank(b));
            best.truncate(MEETING_HITS);
        });
        hits.append(&mut best);
    }
    hits.sort_by(|a, b| a.rank(b));
    let floor = hits.first().map_or(0.0, |hit| hit.score / 2.0);
    hits.retain(|hit| hit.score >= floor);
    hits.truncate(MAX_HITS);

    let mut page = Page {
        slots,
        titles: BTreeMap::new(),
        rows: BTreeMap::new(),
        chars: GUIDE_ROOM,
        bytes: GUIDE_ROOM,
    };
    for hit in &hits {
        page.add(hit.slot, hit.line, hit.at, fits(hit.raw).then_some(hit.raw));
    }
    hits.retain(|hit| page.rows.contains_key(&(hit.slot, hit.line)));
    for hit in &hits {
        page.title(hit.slot);
    }
    for hit in &hits {
        let first = hit.line.saturating_sub(1);
        for (line, raw) in lines(&slots[hit.slot])
            .enumerate()
            .skip(first)
            .take(hit.line - first + 2)
        {
            if let Some((at, _, _)) = parse(raw)
                && fits(raw)
            {
                page.add(hit.slot, line, at, Some(raw));
            }
        }
    }
    out.sections = page.titles;
    for ((slot, _), (row, at)) in page.rows {
        if let Some(at) = at {
            out.included += 1;
            out.times
                .entry(slots[slot].id.clone())
                .or_default()
                .insert(at);
        }
        out.sections.entry(slot).or_default().push_str(&row);
    }
    out
}

pub(super) fn ranked(lines: &[&str], messages: &[Message]) -> Vec<usize> {
    let Some(asked) = messages.iter().rev().find(|m| m.role == "user") else {
        return Vec::new();
    };
    let question = Question::new(&asked.text);
    if question.terms.is_empty() {
        return Vec::new();
    }
    let mut counts = vec![0usize; question.terms.len()];
    let mut hits = Vec::new();
    scan(lines.iter().copied(), &question, |i, _, _, matched| {
        for (index, count) in counts.iter_mut().enumerate() {
            *count += usize::from(has(matched.terms, index));
        }
        hits.push((i, matched));
    });
    let weights: Vec<_> = counts
        .into_iter()
        .map(|n| (1.0 + lines.len() as f64 / n.max(1) as f64).ln())
        .collect();
    hits.sort_by_cached_key(|(_, matched)| {
        std::cmp::Reverse(question.score(*matched, &weights).to_bits())
    });
    hits.into_iter().take(MAX_HITS).map(|(i, _)| i).collect()
}
