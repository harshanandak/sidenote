use super::{FoldedField, SearchIndex, SearchIndexVersion, SearchSource, search};
use crate::core::{Line, Meeting, Summary, parse_transcript};
use std::hint::black_box;
use std::mem::{size_of, size_of_val};
use std::sync::Arc;
use std::time::Instant;

fn meeting(id: &str, title: &str, summary: &str, notes: &str, raw: &str, line: &str) -> Meeting {
    let summary = Summary {
        title: summary.into(),
        ..Summary::default()
    };
    let search = format!(
        "{title}\n{}\n{notes}\n{raw}",
        summary.texts().collect::<Vec<_>>().join("\n")
    )
    .to_lowercase();
    Meeting {
        folder: Default::default(),
        device: None,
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
        notes_freshness: Default::default(),
        notes: notes.into(),
        lines: parse_transcript(line),
        started: None,
        minutes: None,
        export_path: None,
        search,
    }
}

const VERSION: SearchIndexVersion = SearchIndexVersion {
    catalog_epoch: 9,
    mutation_generation: 4,
    visibility_generation: 2,
};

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
    assert_eq!(
        hits.iter()
            .map(|hit| hit.meeting_id.as_str())
            .collect::<Vec<_>>(),
        ["0", "2", "3", "5", "6", "7"]
    );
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
    assert_eq!(
        expansion.snippet.matches.as_slice(),
        std::slice::from_ref(&(0..2))
    );
}

#[test]
fn empty_replacement_removes_old_transcript_hits() {
    let mut meeting = meeting("same-id", "Title", "", "", "Old words", "Old words");
    let old = SearchIndex::from_meetings(Arc::new(vec![meeting.clone()]), VERSION);
    meeting.transcript_raw.clear();
    meeting.lines.clear();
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
fn indexed_search_matches_legacy_search_on_synthetic_catalog() {
    let notes = format!("{}Café café{}", "界".repeat(40), "é".repeat(90));
    let meetings = Arc::new(vec![
        meeting("title", "Title-only İ and ΟΣ", "", "", "", ""),
        meeting("summary", "Meeting", "Summary-only", "", "", ""),
        meeting("notes", "Meeting", "", &notes, "", ""),
        meeting("line", "Meeting", "", "", "Speaker: Line-only", "Line-only"),
        meeting("raw", "Meeting", "", "", "Raw-only\nTwo lines", ""),
        meeting("miss", "Meeting", "", "", "", ""),
    ]);
    let index = SearchIndex::from_meetings(Arc::clone(&meetings), VERSION);
    for query in [
        "title-only",
        "SUMMARY-only",
        "  CAFÉ  ",
        "line-only",
        "raw-only\ntwo",
        "i\u{307}",
        "ΟΣ",
        "οσ",
        "meet",
        "missing",
        "",
        "  ",
    ] {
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
    meeting.lines[0].text = "New words".into();
    let meetings = [meeting];
    let legacy = search(&meetings, "new words");
    assert!(legacy.is_empty());
    let index = SearchIndex::from_meetings(Arc::new(meetings.into()), VERSION);
    assert_eq!(index.query("new words").count(), legacy.len());
}

fn approximate_bytes(index: &SearchIndex) -> (usize, usize) {
    let catalog = &*index.catalog;
    let mut catalog_bytes = size_of_val(catalog) + catalog.capacity() * size_of::<Meeting>();
    let mut index_bytes = size_of_val(index)
        + 2 * size_of::<usize>()
        + index.documents.capacity() * size_of::<Box<[FoldedField]>>();
    for (meeting, fields) in catalog.iter().zip(&index.documents) {
        catalog_bytes += meeting.id.capacity()
            + meeting.title.capacity()
            + meeting.diary_title.capacity()
            + meeting.summary.title.capacity()
            + meeting.notes.capacity()
            + meeting.transcript_raw.capacity()
            + meeting.search.capacity()
            + meeting.lines.capacity() * size_of::<Line>();
        for line in &meeting.lines {
            catalog_bytes += line.text.capacity();
        }
        index_bytes += size_of_val(fields.as_ref());
        for field in fields.as_ref() {
            if let FoldedField::Owned(text) = field {
                index_bytes += text.len();
            }
        }
    }
    (catalog_bytes, index_bytes)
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
    let meetings = (0..MEETINGS)
        .map(|id| {
            let raw = (0..LINES)
                .map(|line| {
                    format!(
                        "Segment {line:03} of archive {id:04} covers café delivery, open questions, and the next milestone."
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let notes = if id.is_multiple_of(10) {
                "Action tracker"
            } else {
                ""
            };
            let meeting = meeting(&id.to_string(), "Workshop", "Decision memo", notes, &raw, &raw);
            assert_eq!(meeting.lines.len(), LINES);
            meeting
        })
        .collect::<Vec<_>>();
    let started = Instant::now();
    let index = SearchIndex::from_meetings(Arc::new(meetings), VERSION);
    let build_ms = started.elapsed().as_secs_f64() * 1_000.0;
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
        let ms = |percentile: usize| {
            samples[(samples.len() * percentile).div_ceil(100) - 1].as_secs_f64() * 1_000.0
        };
        println!(
            "limit={limit:?} queries={} query_p50_ms={:.3} query_p95_ms={:.3}",
            samples.len(),
            ms(50),
            ms(95)
        );
    }
}
