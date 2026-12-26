use super::{DocumentGrams, SearchIndex, SearchIndexVersion, SearchSource, search};
use crate::core::{Line, Meeting, Summary, parse_transcript};
use std::hint::black_box;
use std::mem::{size_of, size_of_val};
use std::sync::Arc;
use std::time::Instant;

pub(super) fn meeting(
    id: &str,
    title: &str,
    summary: &str,
    notes: &str,
    raw: &str,
    line: &str,
) -> Meeting {
    let summary = Summary {
        title: summary.into(),
        ..Summary::default()
    };
    let mut meeting = Meeting {
        folder: Default::default(),
        device: None,
        source_device_id: None,
        id: id.into(),
        title: title.into(),
        diary_title: title.into(),
        summary,
        summary_raw: String::new(),
        draft_raw: String::new(),
        transcript_raw: raw.into(),
        routed: None,
        routed_revision: String::new(),
        summary_language: None,
        interrupted: false,
        notes_freshness: Default::default(),
        notes: notes.into(),
        lines: parse_transcript(line).into(),
        started: None,
        minutes: None,
        export_path: None,
        tags: Vec::new(),
        search: Default::default(),
    };
    meeting.rebuild_search();
    meeting
}

const VERSION: SearchIndexVersion = SearchIndexVersion {
    catalog_epoch: 9,
    mutation_generation: 4,
    visibility_generation: 2,
};

#[test]
fn short_queries_require_a_candidate_gram_after_normalization() {
    let index = SearchIndex::from_meetings(
        Arc::new(vec![meeting("one", "AB É", "", "", "", "")]),
        VERSION,
    );
    for query in [" A ", "AB", "É", "\u{307}"] {
        assert_eq!(index.query(query).required.len(), 1, "{query:?}");
    }
    assert!(index.query(" \t ").required.is_empty());
}

#[test]
fn short_queries_match_linear_search_across_sources_and_byte_boundaries() {
    let meetings = Arc::new(vec![
        meeting("title", "Éé AB AB İ E\u{301}", "ab", "ab", "ab", "ab"),
        meeting("summary", "X", "aB", "ab", "ab", "ab"),
        meeting("notes", "X", "", "אַב ab", "ab", "ab"),
        meeting("line", "X", "", "", "Log: ab", "ab"),
        meeting("raw", "X", "", "", "Log: ab", ""),
        meeting("joined", "a", "", "", "b", ""),
        meeting("miss", "X", "", "", "", ""),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    for query in [
        "", " \t ", " a ", "AB", "É", "א", "i", "\u{307}", "\u{301}", "E\u{301}", "AB AB", "zz",
    ] {
        let expected = search(&meetings, query);
        let actual = index.query(query).collect::<Vec<_>>();
        assert_eq!(actual.len(), expected.len(), "{query:?}");
        for (actual, expected) in actual.iter().zip(&expected) {
            assert_eq!(actual.meeting_id, expected.meeting_id, "{query:?}");
            assert_eq!(actual.source, expected.source, "{query:?}");
            assert_eq!(actual.snippet, expected.snippet, "{query:?}");
            for range in &actual.snippet.matches {
                assert!(actual.snippet.text.get(range.clone()).is_some());
            }
        }
    }
    let hits = index.query("AB").first_hits(6);
    let actual: Vec<_> = hits.iter().map(|hit| hit.source).collect();
    assert_eq!(
        actual,
        [
            SearchSource::Title,
            SearchSource::Summary,
            SearchSource::Notes,
            SearchSource::Transcript,
            SearchSource::Transcript,
        ]
    );
    assert_eq!(hits[0].snippet.matches, [5..7, 8..10]);
}

#[test]
fn limited_query_stops_after_six_hits() {
    let meetings = (0..10)
        .map(|i| {
            let title = if matches!(i, 1 | 4) { "Miss" } else { "Hit" };
            meeting(&i.to_string(), title, "", "", "", "")
        })
        .collect::<Vec<_>>();
    let index = SearchIndex::from_meetings(Arc::new(meetings), VERSION);
    let mut query = index.query("hit");

    assert!(query.first_hits(0).is_empty());
    assert_eq!(query.documents.len(), 10);
    let hits = query.first_hits(6);
    let ids: Vec<_> = hits.iter().map(|hit| hit.meeting_id.as_str()).collect();
    assert_eq!(ids, ["0", "2", "3", "5", "6", "7"]);
    assert_eq!(query.documents.len(), 2);
    assert_eq!(query.first_hits(6).len(), 2);
    assert!(query.first_hits(6).is_empty());
}

#[test]
fn indexed_search_preserves_source_priority_unicode_ranges_and_order() {
    let meetings = [
        meeting("z", "İ Café", "Café", "Café", "Café", "Café"),
        meeting("b", "Title", "Résumé Café", "Café", "Café", "Café"),
        meeting("y", "Title", "", "My Café", "Café", "Café"),
        meeting("a", "Title", "", "", "Speaker: Café", "Café"),
        meeting("c", "Title", "", "", "Speaker: Café", ""),
    ];
    let index = SearchIndex::from_meetings(Arc::new(meetings.into()), VERSION);
    let hits = index.query("  CAFÉ  ").collect::<Vec<_>>();
    let expected = [
        ("z", SearchSource::Title, "İ Café", 3..8),
        ("b", SearchSource::Summary, "Résumé Café", 9..14),
        ("y", SearchSource::Notes, "My Café", 3..8),
        ("a", SearchSource::Transcript, "Café", 0..5),
        ("c", SearchSource::Transcript, "Speaker: Café", 9..14),
    ];
    assert_eq!(hits.len(), expected.len());
    for (hit, (id, source, text, range)) in hits.iter().zip(expected) {
        assert_eq!(hit.meeting_id, id);
        assert_eq!(hit.source, source);
        assert_eq!(hit.snippet.text, text);
        assert_eq!(hit.snippet.matches.as_slice(), &[range]);
    }
    let expansion = index.query("i").first_hits(1).pop().unwrap();
    let expected = std::slice::from_ref(&(0..2));
    assert_eq!(expansion.snippet.matches.as_slice(), expected);
}

#[test]
fn empty_replacement_removes_old_transcript_hits() {
    let mut meeting = meeting("same-id", "Title", "", "", "Old words", "Old words");
    let old = SearchIndex::from_meetings(Arc::new(vec![meeting.clone()]), VERSION);
    meeting.transcript_raw.clear();
    meeting.lines = Vec::new().into();
    // A catalog replacement can update transcript fields while keeping the old prefilter.
    let replacement_version = SearchIndexVersion {
        catalog_epoch: VERSION.catalog_epoch + 1,
        mutation_generation: VERSION.mutation_generation + 1,
        visibility_generation: VERSION.visibility_generation + 1,
    };
    let replacement = SearchIndex::from_meetings(Arc::new(vec![meeting]), replacement_version);

    assert_eq!(old.version(), VERSION);
    assert_eq!(replacement.version(), replacement_version);
    assert_eq!(old.query("old words").first_hits(1).len(), 1);
    assert!(replacement.query("old words").first_hits(1).is_empty());
    let title_hit = replacement.query("title").next().unwrap();
    assert_eq!(title_hit.meeting_id, "same-id");
}

#[test]
fn empty_catalog_replacement_clears_short_hits() {
    let old = SearchIndex::from_meetings(
        Arc::new(vec![meeting("old", "X", "", "", "qz", "")]),
        VERSION,
    );
    let replacement = SearchIndex::from_meetings(
        Arc::new(Vec::new()),
        SearchIndexVersion {
            catalog_epoch: VERSION.catalog_epoch + 1,
            ..VERSION
        },
    );
    for query in ["q", "qz"] {
        assert_eq!(old.query(query).first_hits(1).len(), 1);
        assert!(replacement.query(query).first_hits(1).is_empty());
    }
}

#[test]
fn indexed_search_matches_legacy_search_on_synthetic_catalog() {
    let notes = format!("{}Café café{}", "界".repeat(40), "é".repeat(90));
    let meetings = Arc::new(vec![
        meeting("title", "Title-only İ and ΟΣ", "", "", "", ""),
        meeting("expanded", "İ", "", "", "", ""),
        meeting("summary", "Meeting", "Summary-only", "", "", ""),
        meeting("notes", "Meeting", "", &notes, "", ""),
        meeting("line", "Meeting", "", "", "Speaker: Line-only", "Line-only"),
        meeting("raw", "Meeting", "", "", "Raw-only\nTwo lines", ""),
        meeting("miss", "Meeting", "", "", "", ""),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    let sources = ["title-only", "SUMMARY-only", "line-only", "raw-only\ntwo"];
    let normalized = ["  CAFÉ  ", "i\u{307}", "ΟΣ", "οσ", "é"];
    for query in sources
        .into_iter()
        .chain(normalized)
        .chain(["meet", "missing", "", "  "])
    {
        let legacy = search(&meetings, query);
        let indexed = index.query(query).collect::<Vec<_>>();
        assert_eq!(indexed.len(), legacy.len(), "{query:?}");
        for (left, right) in indexed.iter().zip(&legacy) {
            assert_eq!(left.meeting_id, right.meeting_id, "{query:?}");
            assert_eq!(left.source, right.source, "{query:?}");
            assert_eq!(left.snippet, right.snippet, "{query:?}");
        }
    }
}

#[test]
fn stale_prefilter_excludes_new_transcript_words_like_legacy_search() {
    let mut meeting = meeting("same-id", "Title", "", "", "Old words", "Old words");
    meeting.transcript_raw = "New words".into();
    let mut lines = meeting.lines.to_vec();
    lines[0].text = "New words".into();
    meeting.lines = lines.into();
    assert!(search(std::slice::from_ref(&meeting), "new words").is_empty());
    let index = SearchIndex::from_meetings(Arc::new(vec![meeting]), VERSION);
    assert!(index.query("new words").next().is_none());
}

fn approximate_bytes(index: &SearchIndex) -> (usize, usize) {
    let catalog = &*index.catalog;
    let mut catalog_bytes = size_of_val(catalog) + catalog.capacity() * size_of::<Meeting>();
    let index_bytes = size_of_val(index)
        + 2 * size_of::<usize>()
        + index.documents.get().unwrap().capacity() * size_of::<DocumentGrams>();
    for meeting in catalog.iter() {
        catalog_bytes += meeting.id.capacity()
            + meeting.title.capacity()
            + meeting.diary_title.capacity()
            + meeting.summary.title.capacity()
            + meeting.notes.capacity()
            + meeting.transcript_raw.capacity()
            + meeting.search.text.capacity()
            + size_of_val(&*meeting.search.words)
            + meeting.lines.len() * size_of::<Line>();
        for line in meeting.lines.iter() {
            catalog_bytes += line.text.capacity();
        }
    }
    (catalog_bytes, index_bytes)
}

#[cfg(target_os = "linux")]
fn rss_kb() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read process status");
    let line = status.lines().find(|line| line.starts_with("VmRSS:"));
    let kb = line.unwrap().split_ascii_whitespace().nth(1);
    kb.unwrap().parse().expect("parse VmRSS")
}

#[test]
#[ignore = "benchmark: run explicitly on InstaBox"]
fn measure_grouped_finder_query() {
    let meetings = (0..500)
        .map(|id| {
            let notes = if id % 125 == 0 {
                "Northwind planning"
            } else {
                "Contoso planning"
            };
            let raw = format!("[00:00:02.000] Them (English): {notes}");
            meeting(&id.to_string(), "Planning", "", notes, &raw, &raw)
        })
        .collect();
    let index = SearchIndex::from_meetings(Arc::new(meetings), VERSION);
    let query = super::worker::finder_query(Arc::new(index), "Northwind".into());
    let warm = query();
    assert_eq!(warm.groups.notes.len(), 4);
    assert_eq!(warm.groups.transcript.len(), 4);
    let mut samples = Vec::new();
    for _ in 0..100 {
        let started = Instant::now();
        black_box(query());
        samples.push(started.elapsed());
    }
    samples.sort_unstable();
    let p50 = samples[49].as_secs_f64() * 1_000.0;
    let p95 = samples[94].as_secs_f64() * 1_000.0;
    println!("meetings=500 samples=100 finder_p50_ms={p50:.3} finder_p95_ms={p95:.3}");
}

#[test]
#[ignore = "benchmark: run explicitly on InstaBox"]
fn measure_search_index() {
    const MEETINGS: usize = 2_000;
    const LINES: usize = 256;
    const QUERIES: usize = 120;
    const TERMS: [&str; 6] = [
        "workshop",
        "decision memo",
        "action tracker",
        "CAFÉ delivery",
        "segment 224 of archive 1739",
        "unmatched search term",
    ];
    let body = "covers café delivery, open questions, and the next milestone.";
    let meetings = (0..MEETINGS)
        .map(|id| {
            let raw = (0..LINES)
                .map(|line| format!("Segment {line:03} of archive {id:04} {body}"))
                .collect::<Vec<_>>()
                .join("\n");
            let notes = if id.is_multiple_of(10) {
                "Action tracker"
            } else {
                ""
            };
            let meeting_id = id.to_string();
            let meeting = meeting(&meeting_id, "Workshop", "Decision memo", notes, &raw, &raw);
            assert_eq!(meeting.lines.len(), LINES);
            meeting
        })
        .collect::<Vec<_>>();
    #[cfg(target_os = "linux")]
    let rss_catalog_kb = rss_kb();
    let started = Instant::now();
    let index = SearchIndex::from_meetings(Arc::new(meetings), VERSION);
    let build_ms = started.elapsed().as_secs_f64() * 1_000.0;
    #[cfg(target_os = "linux")]
    println!(
        "rss_catalog_kb={rss_catalog_kb} rss_index_added_kb={}",
        rss_kb() - rss_catalog_kb
    );
    let (catalog_bytes, index_added_bytes) = approximate_bytes(&index);
    println!(
        "meetings={MEETINGS} transcript_lines_per_meeting={LINES} build_ms={build_ms:.3} approximate_catalog_bytes={catalog_bytes} approximate_index_added_bytes={index_added_bytes}"
    );

    for limit in [None, Some(6)] {
        let mut samples = Vec::with_capacity(QUERIES);
        for term in TERMS.iter().copied().cycle().take(QUERIES) {
            let started = Instant::now();
            let mut query = index.query(term);
            let hits = black_box(match limit {
                Some(limit) => query.first_hits(limit),
                None => query.collect::<Vec<_>>(),
            });
            samples.push(started.elapsed());
            drop(hits);
        }
        samples.sort_unstable();
        let p50 = samples[samples.len().div_ceil(2) - 1].as_secs_f64() * 1_000.0;
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1].as_secs_f64() * 1_000.0;
        println!("limit={limit:?} queries={QUERIES} query_p50_ms={p50:.3} query_p95_ms={p95:.3}");
    }
}

#[test]
#[ignore = "benchmark: run explicitly on InstaBox"]
fn measure_short_query_index() {
    const MEETINGS: usize = 2_000;
    const LINES: usize = 256;
    const SAMPLES: usize = 35;
    const TERMS: [&str; 7] = ["a", "z", "ab", "zz", "తెలుగు", "हिन्दी", "🛰"];
    const TOPICS: [&str; 8] = [
        "Rotor inspection",
        "Orchard inventory",
        "Reservoir levels",
        "Café garden",
        "Zinc shipment",
        "Puzzle club",
        "Notebook binding",
        "Cable reuse",
    ];
    const UPDATES: [&str; 8] = [
        "crew checks the instruments before the next shift",
        "counts differ from the estimate, revisit next month",
        "confirm the next lot with the workshop",
        "review the draft diagram and gather comments",
        "old equipment is ready for pickup",
        "place the marked boxes in the storeroom",
        "continue with the second option",
        "compare notes with the previous run",
    ];
    let mut digest = blake3::Hasher::new();
    let meetings = (0..MEETINGS)
        .map(|id| {
            let topic = TOPICS[id % TOPICS.len()];
            let title = format!("{topic} {id:04}");
            let summary = if id % 7 == 0 { "Schedule review" } else { "" };
            let notes = if id % 11 == 0 {
                "Abbreviated notes"
            } else {
                ""
            };
            let term = TERMS[(id / 13) % TERMS.len()];
            let raw = (0..LINES)
                .map(|line| {
                    let update = UPDATES[(id / 8 + line / 32) % UPDATES.len()];
                    let marker = if id % 13 == 0 && line == (id * 17) % LINES {
                        term
                    } else {
                        ""
                    };
                    format!("{line:03} {update} {marker}")
                })
                .collect::<Vec<_>>()
                .join("\n");
            let meeting_id = id.to_string();
            let parsed = if id % 10 == 0 { "" } else { &raw };
            for field in [&*meeting_id, &title, summary, notes, &raw, parsed] {
                digest.update(&(field.len() as u64).to_le_bytes());
                digest.update(field.as_bytes());
            }
            meeting(&meeting_id, &title, summary, notes, &raw, parsed)
        })
        .collect::<Vec<_>>();
    let index = SearchIndex::from_meetings(Arc::new(meetings), VERSION);
    let (_, index_bytes) = approximate_bytes(&index);
    println!(
        "meetings={MEETINGS} transcript_lines={LINES} corpus_blake3={} index_added_bytes={index_bytes}",
        digest.finalize().to_hex()
    );
    assert!(index_bytes <= 4 * 1024 * 1024);

    for limit in [Some(6), None] {
        let mut samples = [const { Vec::new() }; TERMS.len()];
        let mut hit_counts = [0; TERMS.len()];
        for _ in 0..SAMPLES {
            for (slot, term) in TERMS.into_iter().enumerate() {
                let started = Instant::now();
                let mut query = index.query(term);
                let hits = black_box(match limit {
                    Some(limit) => query.first_hits(limit),
                    None => query.collect::<Vec<_>>(),
                });
                samples[slot].push(started.elapsed());
                hit_counts[slot] = hits.len();
            }
        }
        for ((term, mut times), hits) in TERMS.into_iter().zip(samples).zip(hit_counts) {
            times.sort_unstable();
            let p50 = times[SAMPLES.div_ceil(2) - 1].as_secs_f64() * 1_000.0;
            let p95 = times[(SAMPLES * 95).div_ceil(100) - 1].as_secs_f64() * 1_000.0;
            println!(
                "limit={limit:?} term={term:?} hits={hits} samples={SAMPLES} p50_ms={p50:.3} p95_ms={p95:.3}"
            );
        }
    }
}

#[test]
fn final_sigma_preserves_original_ranges() {
    for (body, query) in [("ΟΔΟΣ", "οδος"), ("οδος", "οδοσ"), ("ς", "ς")] {
        let ranges = super::match_ranges(body, query);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0], 0..body.len());
    }
}

#[test]
fn phrases_match_across_whitespace_runs_in_tasks_notes_and_summary() {
    use crate::core::Todo;

    for sep in ["\n", "\r\n", "  ", "\t"] {
        let task_text = format!("Pack{sep}the{sep}red{sep}box{sep}today");
        let note_text = format!("Agreed to move the spring{sep}workshop to the larger hall.");
        let summary_text = format!("Northwind{sep}harbor{sep}review");

        let mut task_meeting = meeting("task-m", "Northwind logistics", "", "", "", "");
        task_meeting.summary.todo.push(Todo {
            task: task_text,
            ..Default::default()
        });
        task_meeting.rebuild_search();

        let note_meeting = meeting("note-m", "Contoso venue", "", &note_text, "", "");
        let summary_meeting = meeting("summary-m", "Northwind recap", &summary_text, "", "", "");

        let meetings = Arc::new(vec![task_meeting, note_meeting, summary_meeting]);
        let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);

        let cases = [
            (
                "task-m",
                SearchSource::Summary,
                format!("the{sep}red{sep}box"),
                ["the red box", "  the   red\tbox  "],
            ),
            (
                "note-m",
                SearchSource::Notes,
                format!("spring{sep}workshop"),
                ["spring workshop", "  spring   workshop  "],
            ),
            (
                "summary-m",
                SearchSource::Summary,
                format!("northwind{sep}harbor{sep}review"),
                ["northwind harbor review", "  northwind\tharbor   review  "],
            ),
        ];

        for (expected_id, expected_source, expected_slice, queries) in cases {
            for query in queries {
                let linear = search(&meetings, query);
                let indexed = index.query(query).collect::<Vec<_>>();
                assert_eq!(linear.len(), 1, "sep={sep:?} query={query:?}");
                assert_eq!(indexed.len(), 1, "sep={sep:?} query={query:?}");
                for hit in [&linear[0], &indexed[0]] {
                    assert_eq!(hit.meeting_id, expected_id, "sep={sep:?} query={query:?}");
                    assert_eq!(hit.source, expected_source, "sep={sep:?} query={query:?}");
                    assert_eq!(hit.snippet.matches.len(), 1, "sep={sep:?} query={query:?}");
                    let range = hit.snippet.matches[0].clone();
                    let matched = hit
                        .snippet
                        .text
                        .get(range)
                        .expect("range on char boundaries");
                    assert!(
                        matched.eq_ignore_ascii_case(&expected_slice),
                        "sep={sep:?} query={query:?} matched={matched:?} expected={expected_slice:?}"
                    );
                }
                assert_eq!(linear[0].snippet, indexed[0].snippet);
            }
        }
    }
}

#[test]
fn phrase_split_across_fields_does_not_match() {
    use crate::core::Todo;

    let mut split_tasks = meeting("two-tasks", "Northwind", "", "", "", "");
    split_tasks.summary.todo.push(Todo {
        task: "Pack the red".into(),
        ..Default::default()
    });
    split_tasks.summary.todo.push(Todo {
        task: "box today".into(),
        ..Default::default()
    });
    split_tasks.rebuild_search();

    let title_and_notes = meeting(
        "title-notes",
        "Northwind spring",
        "",
        "workshop hall",
        "",
        "",
    );
    let summary_and_notes = meeting(
        "summary-notes",
        "Contoso",
        "alpha plan",
        "beta notes",
        "",
        "",
    );
    let notes_and_transcript = meeting(
        "notes-transcript",
        "Contoso",
        "",
        "final check",
        "passed cleanly",
        "passed cleanly",
    );

    let meetings = Arc::new(vec![
        split_tasks,
        title_and_notes,
        summary_and_notes,
        notes_and_transcript,
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);

    for (expected_id, first_word, query) in [
        ("two-tasks", "red", "red box"),
        ("title-notes", "spring", "spring workshop"),
        ("summary-notes", "alpha", "alpha beta"),
        ("notes-transcript", "check", "check passed"),
    ] {
        let prepared = super::PreparedQuery::new(query);
        for m in meetings.iter() {
            assert!(!m.search.contains(query), "{expected_id} {query:?}");
            assert!(
                m.exact_hit(&prepared, true).is_none(),
                "{expected_id} {query:?}"
            );
        }
        let linear = search(&meetings, query);
        let indexed = index.query(query).collect::<Vec<_>>();
        assert_eq!(linear.len(), 1, "{query:?}");
        assert_eq!(indexed.len(), 1, "{query:?}");
        assert_eq!(linear[0].meeting_id, expected_id);
        assert_eq!(indexed[0].meeting_id, expected_id);
        assert_eq!(linear[0].snippet, indexed[0].snippet);
        assert_eq!(linear[0].snippet.matches.len(), 1);
        assert_eq!(
            linear[0]
                .snippet
                .text
                .get(linear[0].snippet.matches[0].clone()),
            Some(first_word)
        );
    }
}

#[test]
fn non_ascii_phrases_across_line_breaks_keep_char_boundary_highlights() {
    let dotted = meeting(
        "dotted",
        "Northwind",
        "",
        "Agenda for \u{130}stanbul\r\nworkshop room",
        "",
        "",
    );
    let sigma = meeting(
        "sigma",
        "Contoso",
        "Route \u{39f}\u{394}\u{39f}\u{3a3}\nworkshop",
        "",
        "",
        "",
    );
    let meetings = Arc::new(vec![dotted, sigma]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);

    for query in [
        "i\u{307}stanbul workshop",
        "  \u{130}STANBUL   workshop  ",
        "i\u{307}stanbul\tworkshop",
    ] {
        let linear = search(&meetings, query);
        let indexed = index.query(query).collect::<Vec<_>>();
        assert_eq!(linear.len(), 1, "{query:?}");
        assert_eq!(indexed.len(), 1, "{query:?}");
        for hit in [&linear[0], &indexed[0]] {
            assert_eq!(hit.meeting_id, "dotted");
            assert_eq!(hit.source, SearchSource::Notes);
            assert_eq!(hit.snippet.matches.len(), 1);
            assert_eq!(
                hit.snippet.text.get(hit.snippet.matches[0].clone()),
                Some("\u{130}stanbul\r\nworkshop")
            );
        }
        assert_eq!(linear[0].snippet, indexed[0].snippet);
    }

    for query in [
        "\u{3bf}\u{3b4}\u{3bf}\u{3c2} workshop",
        "\u{3bf}\u{3b4}\u{3bf}\u{3c3}  workshop",
    ] {
        let linear = search(&meetings, query);
        let indexed = index.query(query).collect::<Vec<_>>();
        assert_eq!(linear.len(), 1, "{query:?}");
        assert_eq!(indexed.len(), 1, "{query:?}");
        for hit in [&linear[0], &indexed[0]] {
            assert_eq!(hit.meeting_id, "sigma");
            assert_eq!(hit.source, SearchSource::Summary);
            assert_eq!(hit.snippet.matches.len(), 1);
            assert_eq!(
                hit.snippet.text.get(hit.snippet.matches[0].clone()),
                Some("\u{39f}\u{394}\u{39f}\u{3a3}\nworkshop")
            );
        }
        assert_eq!(linear[0].snippet, indexed[0].snippet);
    }
}

#[test]
fn forgiving_order_and_index_agree_after_exact_hits() {
    let meetings = Arc::new(vec![
        meeting("raw", "", "", "", "planning", ""),
        meeting("notes", "", "", "planning", "", ""),
        meeting("two", "planninx", "", "", "", ""),
        meeting("summary", "", "planning", "", "", ""),
        meeting("one", "planning", "", "", "", ""),
        meeting("exact", "", "", "", "plannign", ""),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    let linear = search(&meetings, "plannign");
    assert_eq!(
        linear
            .iter()
            .map(|h| h.meeting_id.as_str())
            .collect::<Vec<_>>(),
        ["exact", "one", "two", "summary", "notes", "raw"]
    );
    let indexed = index.query("plannign").collect::<Vec<_>>();
    assert_eq!(indexed.len(), linear.len());
    for (a, b) in indexed.iter().zip(linear) {
        assert_eq!(a.meeting_id, b.meeting_id);
        assert_eq!(a.source, b.source);
        assert_eq!(a.snippet, b.snippet);
    }
}

#[test]
fn reordered_terms_respect_visibility_and_edit_limits() {
    let m = meeting("m", "cat Q123 budget", "", "", "quarter", "");
    assert!(m.search_hit("quater budegt").is_some());
    assert!(m.search_hit_filtered("quater budegt", false).is_none());
    assert!(m.search_hit_filtered("quater", false).is_none());
    assert!(m.search_hit_filtered("budget Q123 cat", false).is_some());
    for query in [
        "budget cot",
        "budget Q124",
        "fudget",
        "buxxet",
        "zoology",
        "budget missing",
    ] {
        assert!(m.search_hit(query).is_none(), "{query}");
    }
}

#[test]
fn highlights_use_original_offsets_for_reordered_unicode_words() {
    for word in ["İstanbul", "हिन्दी", "తెలుగు"] {
        let title = format!("İ {word} budget");
        let m = meeting("m", &title, "", "", "", "");
        let snippet = m.search_hit(&format!("budegt {word}")).unwrap().snippet;
        assert_eq!(
            snippet
                .matches
                .iter()
                .map(|r| &snippet.text[r.clone()])
                .collect::<Vec<_>>(),
            [word, "budget"]
        );
    }
}

#[test]
fn partial_words_rank_between_whole_words_and_typos() {
    let meetings = Arc::new(vec![
        meeting("typo", "plam", "", "", "", ""),
        meeting("middle", "airplane", "", "", "", ""),
        meeting("prefix", "planning", "", "", "", ""),
        meeting("whole", "plan", "", "", "", ""),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    for hits in [search(&meetings, "plan"), index.query("plan").collect()] {
        assert_eq!(
            hits.iter()
                .map(|h| h.meeting_id.as_str())
                .collect::<Vec<_>>(),
            ["whole", "prefix", "middle", "typo"]
        );
    }
}

#[test]
fn a_phrase_starting_inside_a_word_ranks_after_whole_words() {
    let meetings = Arc::new(vec![
        meeting("middle", "airplan budget", "", "", "", ""),
        meeting("prefix", "plan budgets", "", "", "", ""),
        meeting("whole", "plan budget", "", "", "", ""),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    for hits in [
        search(&meetings, "plan budget"),
        index.query("plan budget").collect(),
    ] {
        assert_eq!(
            hits.iter()
                .map(|h| h.meeting_id.as_str())
                .collect::<Vec<_>>(),
            ["whole", "prefix", "middle"]
        );
    }
}

#[test]
fn exact_words_precede_prefixes_and_typos() {
    let meetings = Arc::new(vec![
        meeting("typo", "plam budget", "", "", "", ""),
        meeting("prefix", "", "", "", "planning budget", ""),
        meeting("exact", "", "", "plan budget", "", ""),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    for query in ["budget plan", "plan"] {
        for hits in [search(&meetings, query), index.query(query).collect()] {
            assert_eq!(
                hits.iter()
                    .map(|h| h.meeting_id.as_str())
                    .collect::<Vec<_>>(),
                ["exact", "prefix", "typo"]
            );
            assert_eq!(hits[1].snippet.text, "planning budget");
        }
    }
}

#[test]
fn rebuilding_replaces_words_across_sources() {
    let mut m = meeting("m", "ancient", "earlier", "", "discarded", "");
    m.replace_linked_transcript("published".into());
    assert!(m.search_hit("discardde").is_none());
    assert!(m.search_hit("publisehd").is_some());
    m.title = "current".into();
    m.summary.title = "updated".into();
    m.rebuild_search();
    assert!(m.search_hit("ancinet").is_none());
    assert!(m.search_hit("eariler").is_none());
    assert!(m.search_hit("updat curr").is_some());
    assert!(m.search_hit_filtered("publisehd", false).is_none());
    assert!(m.search_hit_filtered("published", false).is_none());
    let hit = m.search_hit_filtered("currnet", false).unwrap();
    assert_eq!(hit.snippet.text, "current");
}

#[test]
fn unicode_prefix_preserves_original_boundaries() {
    let m = meeting("m", "", "", "", "東京会議 予算", "");
    let hit = m.search_hit("予算 東京").unwrap();
    assert_eq!(
        &hit.snippet.text[hit.snippet.matches[0].clone()],
        "東京会議"
    );
}

#[test]
fn misses_never_walk_original_fields() {
    let m = meeting("m", "", "", "", &"planning budget ".repeat(500), "");
    assert_eq!(m.search.words.len(), 2);
    super::FIELD_WALKS.with(|count| {
        count.set(0);
        for query in ["z", "zo", "zoology", "planning vanished"] {
            assert!(search(std::slice::from_ref(&m), query).is_empty());
        }
        assert_eq!(count.get(), 0);
        assert!(m.search_hit("budegt").is_some());
        assert_eq!(count.get(), 1);
    });
}

#[test]
fn phrase_across_line_break_ranks_ahead_of_typo_match() {
    let meetings = Arc::new(vec![
        meeting("typo", "Northwind spring workshpo", "", "", "", ""),
        meeting(
            "line-break",
            "Contoso",
            "",
            "Agreed on spring\r\nworkshop room",
            "",
            "",
        ),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    for query in ["spring workshop", "  spring\tworkshop  "] {
        let linear = search(&meetings, query);
        let indexed = index.query(query).collect::<Vec<_>>();
        for hits in [&linear, &indexed] {
            assert_eq!(
                hits.iter()
                    .map(|h| h.meeting_id.as_str())
                    .collect::<Vec<_>>(),
                ["line-break", "typo"],
                "{query:?}"
            );
            assert_eq!(hits[0].source, SearchSource::Notes);
            assert_eq!(
                hits[0].snippet.text.get(hits[0].snippet.matches[0].clone()),
                Some("spring\r\nworkshop")
            );
            assert_eq!(hits[1].source, SearchSource::Title);
            assert_eq!(
                hits[1]
                    .snippet
                    .matches
                    .iter()
                    .map(|r| &hits[1].snippet.text[r.clone()])
                    .collect::<Vec<_>>(),
                ["spring", "workshpo"]
            );
        }
        assert_eq!(linear[0].snippet, indexed[0].snippet);
        assert_eq!(linear[1].snippet, indexed[1].snippet);
    }

    let ws_only = meeting("ws", "  \n ", "\t ", "   ", "quarter", "");
    assert!(ws_only.search_hit_filtered("quater", false).is_none());
    assert!(ws_only.search_hit_filtered("quater", true).is_some());

    let ws_notes = meeting("ws-notes", " \t ", "\n", "budget", "quarter", "");
    assert_eq!(
        ws_notes
            .search_hit_filtered("budegt", false)
            .unwrap()
            .source,
        SearchSource::Notes
    );
    assert!(ws_notes.search_hit_filtered("quater", false).is_none());

    let sigma = meeting(
        "sigma",
        "\u{39f}\u{394}\u{39f}\u{3a3} budget",
        "",
        "",
        "",
        "",
    );
    assert!(sigma.search.contains("\u{3bf}\u{3b4}\u{3bf}\u{3c2}"));
    let hit = sigma
        .search_hit("budegt \u{3bf}\u{3b4}\u{3bf}\u{3c2}")
        .unwrap();
    assert_eq!(
        hit.snippet
            .matches
            .iter()
            .map(|r| &hit.snippet.text[r.clone()])
            .collect::<Vec<_>>(),
        ["\u{39f}\u{394}\u{39f}\u{3a3}", "budget"]
    );
}
