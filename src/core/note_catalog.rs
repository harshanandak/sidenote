//! The mixed Notes list and its stable row IDs.

use super::{
    Meeting,
    annotations::{Capture, notebook::Notebook, valid_capture_id},
};
use chrono::{DateTime, Local};
use std::{
    collections::{HashMap, HashSet},
    io,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteType {
    Meeting,
    Annotation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteRow {
    pub id: String,
    pub note_type: NoteType,
    pub title: String,
    pub at: Option<DateTime<Local>>,
    pub minutes: Option<u32>,
    pub steps: Option<u32>,
    pub annotations: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub rows: Vec<NoteRow>,
    pub meetings: usize,
    pub annotations: usize,
    pub notebooks_unavailable: bool,
    pub captures_unavailable: bool,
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
        at: Some(capture.data.created_at_ms)
            .filter(|&ms| ms != 0)
            .and_then(DateTime::from_timestamp_millis)
            .map(|at| at.with_timezone(&Local)),
        minutes: Some(u32::try_from(capture.data.duration_ms.div_ceil(60_000)).unwrap_or(u32::MAX)),
        steps: Some(u32::try_from(capture.data.keyframes.len()).unwrap_or(u32::MAX)),
        annotations: None,
    });
    let pictures: HashMap<_, _> = captures
        .iter()
        .map(|capture| (&capture.folder, capture.data.keyframes.len()))
        .collect();
    let notebook_rows = notebooks.into_iter().map(|notebook| NoteRow {
        id: notebook_id(&notebook.id),
        note_type: NoteType::Annotation,
        title: notebook.title,
        at: notebook
            .id
            .rsplitn(3, '-')
            .nth(2)
            .and_then(|nanos| nanos.parse().ok())
            .map(|nanos| DateTime::from_timestamp_nanos(nanos).with_timezone(&Local)),
        minutes: None,
        steps: Some(
            notebook
                .captures
                .iter()
                .filter_map(|reference| pictures.get(&reference.folder))
                .sum::<usize>()
                .try_into()
                .unwrap_or(u32::MAX),
        ),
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
        captures_unavailable: false,
    }
}

pub fn meeting_id(id: &str) -> String {
    format!("meeting:{id}")
}

pub fn capture_id(c: &Capture) -> String {
    let id = &c.data.id;
    if valid_capture_id(id) {
        return format!("capture:{id}");
    }
    // Catalog IDs use lossless paths. Saved annotation data still uses media::capture_key.
    let path = c.folder.as_os_str();
    #[cfg(windows)]
    let hash = {
        use std::os::windows::ffi::OsStrExt;
        let bytes: Vec<_> = path.encode_wide().flat_map(u16::to_le_bytes).collect();
        blake3::hash(&bytes)
    };
    #[cfg(not(windows))]
    let hash = blake3::hash(path.as_encoded_bytes());
    format!("capture-path:{}", hash.to_hex())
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
        annotations::{Capture, notebook::Notebook, read_capture, scan_roots},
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
                "target": {"windowTitle": name}, "marks": [{"id": 1}, {"id": 2}],
                "keyframes": [{"index": 0}]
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
        assert_eq!(row.minutes, Some(2));
        assert_eq!(row.steps, Some(1));
        assert_eq!(row.annotations, None);
        let row = &result.rows[2];
        assert_eq!(row.title, "Workshop planning");
        assert_eq!(row.minutes, None);
        assert_eq!(row.steps, None);
        assert_eq!(row.annotations, None);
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
        let expected = capture_id(&capture);
        assert!(matches!(parse(&expected), Some(NoteRef::CapturePath(_))));
        for id in [String::new(), "é".repeat(129), "a\nb".into()] {
            capture.data.id = id;
            let result = catalog(&[], std::slice::from_ref(&capture), Ok(vec![]));
            assert_eq!(result.rows[0].id, expected);
        }
        capture.data.id = "é".repeat(128);
        assert_eq!(capture_id(&capture), format!("capture:{}", capture.data.id));
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_capture_paths_have_distinct_fallback_ids() {
        use std::os::unix::ffi::OsStrExt;
        let captures = [b"scan-\x80.scrawl", b"scan-\x81.scrawl"].map(|name| Capture {
            folder: Path::new(std::ffi::OsStr::from_bytes(name)).into(),
            data: Default::default(),
        });
        assert_eq!(catalog(&[], &captures, Ok(vec![])).annotations, 2);
    }

    #[test]
    fn scan_keeps_both_bundles_with_the_same_unsafe_id() {
        let root = tempfile::tempdir().unwrap();
        capture(root.path(), "First", "\n", 1_000);
        capture(root.path(), "Second", "\n", 2_000);
        let scan = scan_roots(&[root.path().to_owned()]);
        assert!(scan.errors.is_empty());
        assert_eq!(scan.captures.len(), 2);
        assert_eq!(catalog(&[], &scan.captures, Ok(vec![])).annotations, 2);
    }

    #[test]
    fn captures_project_zero_and_saturating_durations() {
        let root = tempfile::tempdir().unwrap();
        let mut c = capture(root.path(), "Sketch", "sketch", 1_000);
        for (duration, minutes) in [(0, 0), (u64::MAX, u32::MAX)] {
            c.data.duration_ms = duration;
            let result = catalog(&[], std::slice::from_ref(&c), Ok(vec![]));
            assert_eq!(result.rows[0].minutes, Some(minutes));
        }
    }

    #[test]
    fn signed_notebook_time_sorts_before_an_undated_capture() {
        let root = tempfile::tempdir().unwrap();
        let c = capture(root.path(), "Sketch", "sketch", 0);
        let mut book = Notebook::new("Workshop");
        book.id = "-1000000000-1-1".into();
        let result = catalog(&[], &[c], Ok(vec![book]));
        assert_eq!(result.rows[0].id, "notebook:-1000000000-1-1");
        assert_eq!(result.rows[0].at.unwrap().timestamp(), -1);
        assert!(result.rows[1].at.is_none());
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
        let mut captures = [
            capture(root.path(), "First", "one", 1_000),
            capture(root.path(), "Second", "two", 2_000),
        ];
        captures[0].data.keyframes = (0..3).map(|_| Default::default()).collect();
        captures[1].data.keyframes.clear();
        let missing = capture(root.path(), "Missing", "three", 3_000);
        let mut book = Notebook::new("Workshop");
        book.id = "undated".into();
        for added in captures.iter().chain([&missing]) {
            assert!(book.add(added));
        }

        let result = catalog(&[], &captures, Ok(vec![book]));
        let ids: Vec<_> = result.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["capture:two", "capture:one", "notebook:undated"]);
        let row = &result.rows[2];
        assert_eq!(row.note_type, NoteType::Annotation);
        assert_eq!(row.title, "Workshop");
        assert_eq!(row.minutes, None);
        assert_eq!(row.steps, Some(3));
        assert_eq!(row.annotations, Some(3));
        assert!(row.at.is_none());
    }
}
