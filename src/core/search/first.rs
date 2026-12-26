use super::{Meeting, PreparedQuery, SearchHit, SearchSource, forgiving, snippet_with_ranges};
use std::ops::Range;

pub(super) type Key = (u8, u8, usize);

pub(super) fn partial_key(tier: u8) -> Key {
    (tier, 0, 0)
}

pub(super) struct Candidate<'a> {
    pub meeting: &'a Meeting,
    pub source: SearchSource,
    pub text: &'a str,
    pub snippet: Match<'a>,
}

pub(super) enum Match<'a> {
    Exact(&'a PreparedQuery),
    Forgiving(Vec<Range<usize>>),
}

#[cfg(test)]
thread_local! {
    static FINISHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Candidate<'_> {
    pub(super) fn finish(self) -> SearchHit {
        #[cfg(test)]
        FINISHED.with(|n| n.set(n.get() + 1));
        SearchHit {
            meeting_id: self.meeting.id.clone(),
            source: self.source,
            snippet: match self.snippet {
                Match::Forgiving(ranges) => snippet_with_ranges(self.text, ranges),
                Match::Exact(prepared) => prepared.make_snippet(self.text),
            },
        }
    }
}

/// Whole words precede all ranked results. Equal keys retain insertion order,
/// with partial matches inserted before any forgiving matches.
/// A prefix tier means at least one term has no exact vocabulary entry,
/// so even a fallback for that meeting cannot beat an earlier (1, 0, 0).
pub fn search_first(meetings: &[Meeting], query: &str, limit: usize) -> Vec<SearchHit> {
    if limit == 0 {
        return Vec::new();
    }
    let prepared = PreparedQuery::new(query);
    let q = &prepared.normalized;
    let mut hits = Vec::new();
    let mut misses = Vec::new();
    let mut ranked = Vec::new();
    let mut prefixes = 0;
    for meeting in meetings {
        #[cfg(test)]
        VISITED.with(|n| n.set(n.get() + 1));
        if meeting.search.contains_normalized(q) {
            let tier = meeting.search.partial_tier(q);
            if tier == Some(1) && prefixes >= limit - hits.len() {
                continue;
            }
            if let Some(candidate) = meeting.find_hit_in_fields(&prepared, true) {
                if let Some(tier) = tier {
                    prefixes += usize::from(tier == 1);
                    ranked.push((partial_key(tier), candidate));
                } else {
                    hits.push(candidate.finish());
                    if hits.len() == limit {
                        return hits;
                    }
                }
                continue;
            }
        }
        misses.push(meeting);
    }
    let remaining = limit - hits.len();
    ranked.sort_by_key(|r| r.0);
    ranked.truncate(remaining);
    if let Some(mut matcher) = forgiving::Matcher::new(q) {
        for meeting in misses {
            let bound = ranked.get(remaining - 1).map(|r| r.0);
            if let Some((key, candidate)) = matcher.candidate(meeting, true, bound) {
                let at = ranked.partition_point(|r| r.0 <= key);
                if at < remaining {
                    ranked.insert(at, (key, candidate));
                    ranked.truncate(remaining);
                }
            }
        }
    }
    hits.extend(ranked.into_iter().map(|(_, candidate)| candidate.finish()));
    hits
}

#[cfg(test)]
mod tests {
    use super::super::{index_tests::meeting, search};
    use super::*;

    #[test]
    fn finder_first_matches_full_search() {
        let fields = [
            "",
            "budget",
            "budgeting",
            "rebudget",
            "budegt",
            "project budget",
            "budget project",
            "projected budgets",
            "one two",
            "two one",
            "!!!",
            "ΟΣ ς",
            "İstanbul",
            "東京 会議",
            "हिन्दी",
            "a",
            "ab",
            "projected budget",
        ];
        let mut seed = 19_u32;
        let mut pick = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            fields[seed as usize % fields.len()]
        };
        for n in 0..40 {
            let catalog: Vec<_> = (0..n)
                .map(|id| {
                    let raw = pick();
                    meeting(&id.to_string(), pick(), pick(), pick(), raw, raw)
                })
                .collect();
            for query in fields.into_iter().chain([
                "  ",
                "b",
                "bu",
                "budg",
                "udge",
                "budjet",
                "project budg",
                "get proj",
                "ος",
                "σ",
                "İ",
                "東",
                "हिन्",
                "missing",
            ]) {
                let full = search(&catalog, query);
                for limit in [0, 1, 6, n + 1] {
                    let expected = &full[..limit.min(full.len())];
                    FINISHED.with(|c| c.set(0));
                    assert_eq!(
                        search_first(&catalog, query, limit),
                        expected,
                        "n={n} query={query:?} limit={limit}"
                    );
                    assert_eq!(FINISHED.with(|c| c.get()), expected.len());
                }
            }
        }
    }

    #[test]
    fn finder_first_stops_at_last_whole_word() {
        let catalog: Vec<_> = (0..20)
            .map(|id| {
                meeting(
                    &id.to_string(),
                    if id % 2 == 0 { "budgeting" } else { "budget" },
                    "",
                    "",
                    "",
                    "",
                )
            })
            .collect();
        VISITED.with(|c| c.set(0));
        FINISHED.with(|c| c.set(0));
        assert_eq!(search_first(&catalog, "budget", 6).len(), 6);
        assert_eq!(VISITED.with(|c| c.get()), 12);
        assert_eq!(FINISHED.with(|c| c.get()), 6);
    }

    #[test]
    fn finder_first_late_title_beats_transcript_ties() {
        let mut catalog: Vec<_> = (0..12)
            .map(|id| meeting(&id.to_string(), "", "", "", "budget", "budget"))
            .collect();
        catalog.push(meeting("last", "budget", "", "", "", ""));
        for query in ["budegt", "budg", "udge", "budget"] {
            assert_eq!(
                search_first(&catalog, query, 6),
                &search(&catalog, query)[..6]
            );
        }
    }

    #[test]
    fn finder_first_normalizes_within_fields_only() {
        for separator in ["\n", "   ", "\t"] {
            let phrase = format!("red{separator}box");
            let split = meeting("split", "red", "", "box", "", "");
            let single = meeting("single", "", "", &phrase, "", "");
            let prepared = PreparedQuery::new("red box");
            assert!(split.exact_hit(&prepared, true).is_none());
            assert!(single.exact_hit(&prepared, true).is_some());
            let catalog = [split, single, meeting("sigma", "ΟΣ", "", "", "", "")];
            for query in ["red box", &phrase, "ος", "οσ"] {
                let full = search(&catalog, query);
                assert_eq!(
                    full[0].meeting_id,
                    if query.starts_with("red") {
                        "single"
                    } else {
                        "sigma"
                    }
                );
                for limit in [0, 1, 6, 10] {
                    assert_eq!(
                        search_first(&catalog, query, limit),
                        &full[..limit.min(full.len())]
                    );
                }
            }
        }
    }
}
