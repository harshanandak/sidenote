use super::paragraphs::{ParagraphCache, TranscriptInput};
use sidenote::core::{Line, meeting_parts::Part};
use std::{borrow::Cow, sync::Arc};

fn line(seconds: u64, text: &str) -> Line {
    Line {
        at: format!("0:{seconds:02}"),
        seconds: Some(seconds),
        who: "Maya".into(),
        language: "English".into(),
        text: text.into(),
    }
}

fn part(id: &str, duration_ms: u64) -> Part {
    Part {
        id: id.into(),
        duration_ms,
        started_ms: 0,
    }
}

fn input(lines: &[Line]) -> TranscriptInput<'_> {
    TranscriptInput {
        id: "123".into(),
        routed_revision: "first".into(),
        lines: Cow::Borrowed(lines),
        parts: Cow::Borrowed(&[]),
        original: false,
        filter: "".into(),
        cited_line: None,
    }
}

#[test]
fn unchanged_revision_reuses_prepared_descriptors() {
    let lines = [line(0, "one"), line(2, "two")];
    let mut cache = ParagraphCache::default();
    let first = cache.prepare(input(&lines));
    let reloaded = lines.to_vec();
    assert!(Arc::ptr_eq(&first, &cache.prepare(input(&reloaded))));
    assert_eq!(first.paragraphs[0].text, "one two");
    assert!(first.has_speaker);

    let mut changed = reloaded;
    changed[1].text = "दो".into();
    let edited = cache.prepare(input(&changed));
    assert_eq!(edited.paragraphs[0].text, "one दो");

    changed[1].language = "Hindi".into();
    let fresh = cache.prepare(input(&changed));
    assert_eq!(fresh.paragraphs.len(), 2);
    assert_eq!(fresh.paragraphs[1].text, "दो");
    let original = cache.prepare(TranscriptInput {
        original: true,
        ..input(&changed)
    });
    assert!(!Arc::ptr_eq(&fresh, &original));
    let revised = cache.prepare(TranscriptInput {
        original: true,
        routed_revision: "second".into(),
        ..input(&changed)
    });
    assert!(!Arc::ptr_eq(&original, &revised));
    let another_meeting = cache.prepare(TranscriptInput {
        id: "456".into(),
        original: true,
        routed_revision: "second".into(),
        ..input(&changed)
    });
    assert!(!Arc::ptr_eq(&revised, &another_meeting));
}

#[test]
fn empty_revision_and_part_change_clear_old_map() {
    let lines = [line(0, "one"), line(2, "two"), line(4, "three")];
    let mut parts = [part("125", 4_000), part("124", 2_000)];
    let mut cache = ParagraphCache::default();
    let first = cache.prepare(TranscriptInput {
        parts: Cow::Borrowed(&parts),
        ..input(&lines)
    });
    assert_eq!(first.paragraphs[0].last, 1);
    assert_eq!(first.paragraphs[1].first, 2);
    assert!(first.paragraphs[1].resumed);

    parts.swap(0, 1);
    let reordered = cache.prepare(TranscriptInput {
        parts: Cow::Borrowed(&parts),
        ..input(&lines)
    });
    assert_eq!(reordered.paragraphs[0].last, 0);
    assert_eq!(reordered.paragraphs[1].first, 1);
    assert_eq!(reordered.paragraphs[1].last, 2);
    assert!(reordered.paragraphs[1].resumed);

    let empty = cache.prepare(TranscriptInput {
        parts: Cow::Borrowed(&parts),
        ..input(&[])
    });
    assert!(empty.paragraphs.is_empty());
    assert!(!empty.has_speaker);
}

#[test]
fn citation_split_keeps_original_line_mapping() {
    let lines = [line(0, "one"), line(2, "दो"), line(4, "three")];
    let parts = [part("124", 4_000), part("125", 2_000)];
    let mut cache = ParagraphCache::default();
    let unfiltered = cache.prepare(TranscriptInput {
        parts: Cow::Borrowed(&parts),
        ..input(&lines)
    });
    assert_eq!(unfiltered.paragraphs[0].last, 1);
    let cited = cache.prepare(TranscriptInput {
        parts: Cow::Borrowed(&parts),
        cited_line: Some(1),
        ..input(&lines)
    });
    let filtered = cache.prepare(TranscriptInput {
        parts: Cow::Borrowed(&parts),
        filter: "दो".into(),
        cited_line: Some(1),
        ..input(&lines)
    });
    assert!(cited.paragraphs.iter().all(|row| row.matches_filter));
    let mapping: Vec<_> = filtered
        .paragraphs
        .iter()
        .map(|row| (row.first, row.last, row.matches_filter, row.resumed))
        .collect();
    assert_eq!(
        mapping,
        [
            (0, 0, false, false),
            (1, 1, true, false),
            (2, 2, false, true)
        ]
    );
    assert_eq!(filtered.paragraphs[1].line(&lines).at, "0:02");
}
