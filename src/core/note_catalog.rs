//! The mixed Notes list and its stable row IDs.

use super::{
    Meeting,
    annotations::{Capture, media, notebook::Notebook},
};
use chrono::{DateTime, Local};
use std::{collections::HashSet, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteType {
    Meeting,
    Annotation,
}

pub struct NoteRow {
    pub id: String,
    pub note_type: NoteType,
    pub title: String,
    pub at: Option<DateTime<Local>>,
    pub minutes: Option<u32>,
    pub steps: Option<u32>,
    pub annotations: Option<u32>,
}

pub struct Catalog {
    pub rows: Vec<NoteRow>,
    pub meetings: usize,
    pub annotations: usize,
    pub notebooks_unavailable: bool,
}

pub fn catalog(
    meetings: &[Meeting],
    captures: &[Capture],
    notebooks: io::Result<Vec<Notebook>>,
) -> Catalog {
    let notebooks_unavailable = notebooks.is_err();
    let notebooks = notebooks.unwrap_or_default();
    let meeting_rows = meetings.iter().map(|meeting| NoteRow {
        id: meeting_id(&meeting.id),
        note_type: NoteType::Meeting,
        title: meeting.title.clone(),
        at: meeting.started,
        minutes: None,
        steps: None,
        annotations: None,
    });
    let capture_rows = captures.iter().map(|capture| NoteRow {
        id: capture_id(capture),
        note_type: NoteType::Annotation,
        title: capture.title().into(),
        at: DateTime::from_timestamp_millis(capture.data.created_at_ms)
            .map(|at| at.with_timezone(&Local)),
        minutes: Some(u32::try_from(capture.data.duration_ms.div_ceil(60_000)).unwrap_or(u32::MAX)),
        steps: Some(u32::try_from(capture.data.marks.len()).unwrap_or(u32::MAX)),
        annotations: None,
    });
    let notebook_rows = notebooks.into_iter().map(|notebook| NoteRow {
        id: notebook_id(&notebook.id),
        note_type: NoteType::Annotation,
        title: notebook.title,
        at: notebook
            .id
            .split_once('-')
            .and_then(|(nanos, _)| nanos.parse().ok())
            .map(|nanos| DateTime::from_timestamp_nanos(nanos).with_timezone(&Local)),
        minutes: None,
        steps: None,
        annotations: Some(u32::try_from(notebook.captures.len()).unwrap_or(u32::MAX)),
    });

    let mut seen = HashSet::new();
    let mut rows: Vec<_> = meeting_rows
        .chain(capture_rows)
        .chain(notebook_rows)
        .filter(|row| seen.insert(row.id.clone()))
        .collect();
    rows.sort_unstable_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));

    let meetings = rows
        .iter()
        .filter(|row| row.note_type == NoteType::Meeting)
        .count();
    Catalog {
        annotations: rows.len() - meetings,
        rows,
        meetings,
        notebooks_unavailable,
    }
}

pub fn meeting_id(id: &str) -> String {
    format!("meeting:{id}")
}

pub fn capture_id(c: &Capture) -> String {
    let id = &c.data.id;
    if !id.is_empty() && id.chars().take(129).count() <= 128 && !id.chars().any(char::is_control) {
        format!("capture:{id}")
    } else {
        format!("capture-path:{}", media::capture_key(c))
    }
}

pub fn notebook_id(id: &str) -> String {
    format!("notebook:{id}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteRef<'a> {
    Meeting(&'a str),
    Capture(&'a str),
    CapturePath(&'a str),
    Notebook(&'a str),
}

/// Parse an opaque row ID. Consumers should preserve strings with unknown prefixes.
pub fn parse(id: &str) -> Option<NoteRef<'_>> {
    let (prefix, raw) = id.split_once(':')?;
    if raw.is_empty() {
        return None;
    }
    match prefix {
        "meeting" => Some(NoteRef::Meeting(raw)),
        "capture" => Some(NoteRef::Capture(raw)),
        "capture-path" => Some(NoteRef::CapturePath(raw)),
        "notebook" => Some(NoteRef::Notebook(raw)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{NoteRef, NoteType, capture_id, catalog, meeting_id, notebook_id, parse};
    use crate::core::{
        Meeting,
        annotations::{Capture, media, notebook::Notebook, read_capture},
        scan_catalog,
    };
    use serde_json::json;
    use std::{fs, io, path::Path};

    fn meeting(root: &Path, id: &str, started_ms: Option<i64>) {
        let folder = root.join("meetings").join(id);
        fs::create_dir_all(&folder).unwrap();
        if let Some(started_ms) = started_ms {
            fs::write(
                folder.join("manifest.json"),
                json!({"created_at_ms": started_ms, "duration_ms": 240_000}).to_string(),
            )
            .unwrap();
            fs::write(
                folder.join("english-summary.json"),
                r#"{"title":"Workshop planning"}"#,
            )
            .unwrap();
        } else {
            fs::write(folder.join("notes.md"), "Bring two sample cards.").unwrap();
        }
    }

    fn meetings(root: &Path) -> Vec<Meeting> {
        let (meetings, errors) = scan_catalog(root, &root.join("meetings"), &root.join("peers"));
        assert!(errors.is_empty(), "{errors:?}");
        meetings
    }

    fn capture(root: &Path, name: &str, id: &str, at: i64) -> Capture {
        let folder = root.join(format!("{name}.scrawl"));
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("scrawl.json"),
            json!({
                "id": id, "createdAtMs": at, "durationMs": 90_000,
                "target": {"windowTitle": name}, "marks": [{"id": 1}, {"id": 2}]
            })
            .to_string(),
        )
        .unwrap();
        read_capture(&folder).unwrap()
    }

    #[test]
    fn meetings_captures_and_notebooks_list_newest_first_with_type_counts() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        meeting(path, "100-1", Some(1_000));
        meeting(path, "300-1", Some(3_000));
        meeting(path, "900-1", None);
        let captures = [
            capture(path, "Sketch", "one", 2_000),
            capture(path, "Review", "two", 3_000),
        ];
        let mut book = Notebook::new("Field guide");
        book.id = "3000000001-1-1".into();

        let result = catalog(&meetings(path), &captures, Ok(vec![book]));
        let ids: Vec<_> = result.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "notebook:3000000001-1-1",
                "capture:two",
                "meeting:300-1",
                "capture:one",
                "meeting:100-1",
                "meeting:900-1",
            ]
        );
        assert_eq!((result.meetings, result.annotations), (3, 3));
        assert!(!result.notebooks_unavailable);
        assert_eq!(
            result.rows[0].at.unwrap().timestamp_nanos_opt(),
            Some(3_000_000_001)
        );
        let row = &result.rows[1];
        assert_eq!(row.note_type, NoteType::Annotation);
        assert_eq!(row.title, "Review");
        assert_eq!(
            (row.minutes, row.steps, row.annotations),
            (Some(2), Some(2), None)
        );
        let row = &result.rows[2];
        assert_eq!(row.title, "Workshop planning");
        assert_eq!(
            (row.minutes, row.steps, row.annotations),
            (None, None, None)
        );
    }

    #[test]
    fn a_notes_only_meeting_stays_one_meeting_row() {
        let root = tempfile::tempdir().unwrap();
        meeting(root.path(), "100-1", None);
        let result = catalog(&meetings(root.path()), &[], Ok(vec![]));
        assert_eq!(result.rows.len(), 1);
        let row = &result.rows[0];
        assert_eq!(row.id, "meeting:100-1");
        assert_eq!(row.note_type, NoteType::Meeting);
        assert!(row.at.is_none());
    }

    #[test]
    fn the_same_raw_id_as_meeting_and_capture_gives_two_distinct_rows() {
        let root = tempfile::tempdir().unwrap();
        meeting(root.path(), "100-1", None);
        let capture = capture(root.path(), "Sketch", "100-1", 1_000);
        let result = catalog(&meetings(root.path()), &[capture], Ok(vec![]));
        let ids: Vec<_> = result.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["capture:100-1", "meeting:100-1"]);
    }

    #[test]
    fn duplicate_note_ids_keep_the_first_row() {
        let root = tempfile::tempdir().unwrap();
        let first = capture(root.path(), "First", "sketch", 1_000);
        let mut later = first.clone();
        later.data.target.window_title = Some("Later".into());
        later.data.created_at_ms = 2_000;
        let result = catalog(&[], &[first, later], Ok(vec![]));
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].title, "First");
        assert_eq!(result.annotations, 1);
    }

    #[test]
    fn a_capture_with_an_unsafe_data_id_falls_back_to_its_path_key() {
        let root = tempfile::tempdir().unwrap();
        let mut capture = capture(root.path(), "Sketch", "", 1_000);
        let key = media::capture_key(&capture);
        let expected = format!("capture-path:{key}");
        for id in [String::new(), "é".repeat(129), "a\nb".into()] {
            capture.data.id = id;
            let result = catalog(&[], std::slice::from_ref(&capture), Ok(vec![]));
            assert_eq!(result.rows[0].id, expected);
        }
        assert_eq!(parse(&expected), Some(NoteRef::CapturePath(&key)));
        capture.data.id = "é".repeat(128);
        assert_eq!(capture_id(&capture), format!("capture:{}", capture.data.id));
    }

    #[test]
    fn a_failed_notebook_list_keeps_meetings_and_captures() {
        let root = tempfile::tempdir().unwrap();
        meeting(root.path(), "100-1", None);
        let capture = capture(root.path(), "Sketch", "sketch", 1_000);
        let result = catalog(
            &meetings(root.path()),
            &[capture],
            Err(io::Error::other("Synthetic notebook error")),
        );
        assert!(result.notebooks_unavailable);
        let ids: Vec<_> = result.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["capture:sketch", "meeting:100-1"]);
    }

    #[test]
    fn note_ids_round_trip_and_unknown_prefixes_parse_to_none() {
        let root = tempfile::tempdir().unwrap();
        let capture = capture(root.path(), "Sketch", "meeting:100-1", 1_000);
        assert_eq!(parse(&meeting_id("100-1")), Some(NoteRef::Meeting("100-1")));
        assert_eq!(
            parse(&capture_id(&capture)),
            Some(NoteRef::Capture("meeting:100-1"))
        );
        assert_eq!(
            parse(&notebook_id("7-1-1")),
            Some(NoteRef::Notebook("7-1-1"))
        );
        for id in ["personal:x", "zzz:1", "meeting", "capture:"] {
            assert_eq!(parse(id), None, "{id}");
        }
    }

    #[test]
    fn notebook_rows_follow_the_chosen_rule() {
        let root = tempfile::tempdir().unwrap();
        let captures = [
            capture(root.path(), "First", "one", 1_000),
            capture(root.path(), "Second", "two", 2_000),
        ];
        let mut book = Notebook::new("Workshop");
        book.id = "undated".into();
        assert!(book.add(&captures[0]));

        let result = catalog(&[], &captures, Ok(vec![book]));
        let ids: Vec<_> = result.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["capture:two", "capture:one", "notebook:undated"]);
        let row = &result.rows[2];
        assert_eq!(row.note_type, NoteType::Annotation);
        assert_eq!(row.title, "Workshop");
        assert_eq!(
            (row.minutes, row.steps, row.annotations),
            (None, None, Some(1))
        );
        assert!(row.at.is_none());
    }
}
