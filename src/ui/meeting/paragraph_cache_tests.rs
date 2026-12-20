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

fn input<'a>(lines: &Arc<[Line]>, parts: &'a [Part]) -> TranscriptInput<'a> {
    TranscriptInput {
        id: "123".into(),
        routed_revision: "first".into(),
        lines: Arc::clone(lines),
        parts: Cow::Borrowed(parts),
        original: false,
        filter: "".into(),
        cited_line: None,
    }
}

#[test]
fn unchanged_revision_reuses_prepared_descriptors() {
    let lines: Arc<[Line]> = [line(0, "one"), line(2, "two")].into();
    let mut cache = ParagraphCache::default();
    let first = cache.prepare(None, input(&lines, &[]));
    let mut changed = Arc::clone(&lines);
    assert!(Arc::ptr_eq(
        &first,
        &cache.prepare(None, input(&changed, &[]))
    ));
    assert_eq!(first.paragraphs[0].text, "one two");
    assert!(first.has_speaker);

    Arc::make_mut(&mut changed)[1].text = "dos".into();
    let edited = cache.prepare(None, input(&changed, &[]));
    assert_eq!(edited.paragraphs[0].text, "one dos");

    Arc::make_mut(&mut changed)[1].language = "Hindi".into();
    let mut request = input(&changed, &[]);
    let fresh = cache.prepare(None, request.clone());
    assert_eq!(fresh.paragraphs.len(), 2);
    assert_eq!(fresh.paragraphs[1].text, "dos");
    request.original = true;
    let original = cache.prepare(None, request.clone());
    assert!(!Arc::ptr_eq(&fresh, &original));
    request.routed_revision = "second".into();
    let revised = cache.prepare(None, request.clone());
    assert!(!Arc::ptr_eq(&original, &revised));
    request.id = "456".into();
    let another_meeting = cache.prepare(None, request);
    assert!(!Arc::ptr_eq(&revised, &another_meeting));
}

#[test]
fn empty_revision_and_part_change_clear_old_map() {
    let lines: Arc<[Line]> = [line(0, "one"), line(2, "two"), line(4, "three")].into();
    let mut parts = [part("124", 2_000), part("125", 4_000)];
    let mut cache = ParagraphCache::default();
    let first = cache.prepare(None, input(&lines, &parts));
    assert_eq!(first.paragraphs[0].last, 0);
    assert_eq!(first.paragraphs[1].first, 1);
    assert_eq!(first.paragraphs[1].last, 2);
    assert!(first.paragraphs[1].resumed);

    parts.swap(0, 1);
    let reordered = cache.prepare(None, input(&lines, &parts));
    assert_eq!(reordered.paragraphs[0].last, 1);
    assert_eq!(reordered.paragraphs[1].first, 2);
    assert!(reordered.paragraphs[1].resumed);

    parts[0].duration_ms = 2_000;
    let corrected = cache.prepare(None, input(&lines, &parts));
    assert_eq!(corrected.paragraphs[1].first, 1);
    assert!(corrected.paragraphs[1].resumed);

    let empty = cache.prepare(None, input(&Arc::default(), &parts));
    assert!(empty.paragraphs.is_empty());
    assert!(!empty.has_speaker);
}

#[test]
fn citation_split_keeps_original_line_mapping() {
    let lines: Arc<[Line]> = [line(0, "one"), line(2, "दो"), line(4, "three")].into();
    let parts = [part("124", 4_000), part("125", 2_000)];
    let mut cache = ParagraphCache::default();
    let mut request = input(&lines, &parts);
    let unfiltered = cache.prepare(None, request.clone());
    assert_eq!(unfiltered.paragraphs[0].last, 1);
    request.cited_line = Some(1);
    let cited = cache.prepare(None, request.clone());
    assert_eq!(
        (cited.paragraphs[1].first, cited.paragraphs[1].last),
        (1, 1)
    );
    assert!(cited.paragraphs.iter().all(|row| row.matches_filter));
    request.filter = "दो".into();
    let filtered = cache.prepare(None, request);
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

#[test]
fn cached_saved_parts_reuses_arc_until_lines_snapshot_or_id_changes() {
    let dir = tempfile::tempdir().unwrap();
    let ui = super::ReadingUi::new(dir.path());
    let lines_a: Arc<[Line]> = [line(0, "one"), line(2, "two")].into();
    let first = ui.cached_saved_parts("1800000000999-1", &lines_a);
    let second = ui.cached_saved_parts("1800000000999-1", &lines_a);
    assert!(Arc::ptr_eq(&first, &second));

    let lines_b: Arc<[Line]> = [line(0, "one"), line(2, "two"), line(4, "three")].into();
    let reloaded = ui.cached_saved_parts("1800000000999-1", &lines_b);
    assert!(!Arc::ptr_eq(&first, &reloaded));

    let other = ui.cached_saved_parts("1800000000999-2", &lines_b);
    assert!(!Arc::ptr_eq(&reloaded, &other));
}
