use super::*;
use crate::core::annotations::{Scrawl, Target};
use serde_json::json;
use std::{fs, io::ErrorKind, thread};

const PERSONAL_ID: &str = "personal:11111111-2222-4333-8444-555555555555";

fn store(dir: &tempfile::TempDir) -> NotePicturesStore {
    NotePicturesStore::new(dir.path().to_path_buf())
}

fn capture(id: &str, created_at_ms: i64, title: &str) -> Capture {
    Capture {
        folder: PathBuf::from(format!("/synthetic/{id}.hexannotation")),
        data: Scrawl {
            id: id.to_owned(),
            created_at_ms,
            duration_ms: 5_000,
            target: Target {
                window_title: Some(title.to_owned()),
                ..Target::default()
            },
            ..Scrawl::default()
        },
    }
}

#[test]
fn missing_file_loads_empty_and_begin_replace_cancel_work() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);

    let initial = s.load().unwrap();
    assert_eq!(initial.links_len(), 0);
    assert_eq!(initial.waiting(), None);
    assert!(!s.cancel().unwrap());

    s.begin("meeting:first", 1_000).unwrap();
    let w = s.load().unwrap().waiting().cloned().unwrap();
    assert_eq!(w.note_id, "meeting:first");
    assert_eq!(w.pressed_at_ms, 1_000);

    s.begin(PERSONAL_ID, 2_000).unwrap();
    let w = s.load().unwrap().waiting().cloned().unwrap();
    assert_eq!(w.note_id, PERSONAL_ID);
    assert_eq!(w.pressed_at_ms, 2_000);

    assert!(s.cancel().unwrap());
    assert_eq!(s.load().unwrap().waiting(), None);
    assert!(!s.cancel().unwrap());
}

#[test]
fn arrive_matches_single_unlinked_capture_within_window_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let pressed = 1_700_000_000_000_i64;

    assert_eq!(s.arrive(&[]).unwrap(), ArriveOutcome::Idle);

    s.begin("meeting:100-1", pressed).unwrap();
    let before = capture("before", pressed - 1, "Meeting 100-1");
    let after = capture("after", pressed + WAIT_WINDOW_MS + 1, "Meeting 100-1");
    let bad_id = capture("bad\nid", pressed + 100, "Meeting 100-1");
    assert_eq!(
        s.arrive(&[before, after, bad_id]).unwrap(),
        ArriveOutcome::Waiting
    );
    assert!(s.load().unwrap().waiting().is_some());

    let at_start = capture("start", pressed, "Unrelated title");
    assert_eq!(
        s.arrive(&[at_start.clone(), at_start]).unwrap(),
        ArriveOutcome::Linked {
            capture_id: "start".to_owned(),
            note_id: "meeting:100-1".to_owned(),
        }
    );
    assert_eq!(s.load().unwrap().waiting(), None);
    assert_eq!(
        s.note_of("start").unwrap().as_deref(),
        Some("meeting:100-1")
    );

    s.begin("meeting:200-1", pressed).unwrap();
    let already_linked = capture("start", pressed + 50, "already");
    let at_end = capture("end", pressed + WAIT_WINDOW_MS, "boundary");
    assert_eq!(
        s.arrive(&[already_linked, at_end]).unwrap(),
        ArriveOutcome::Linked {
            capture_id: "end".to_owned(),
            note_id: "meeting:200-1".to_owned(),
        }
    );
    assert_eq!(s.note_of("end").unwrap().as_deref(), Some("meeting:200-1"));
}

#[test]
fn arrive_clears_waiting_and_links_nothing_when_ambiguous() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let pressed = 10_000_i64;
    s.begin("meeting:100-1", pressed).unwrap();

    let one = capture("one", pressed + 10, "exact match");
    let two = capture("two", pressed + 20, "other");
    assert_eq!(s.arrive(&[one, two]).unwrap(), ArriveOutcome::Ambiguous);
    assert_eq!(s.load().unwrap().waiting(), None);
    assert_eq!(s.note_of("one").unwrap(), None);
    assert_eq!(s.note_of("two").unwrap(), None);
}

#[test]
fn link_and_unlink_return_previous_value_and_validate_ids() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);

    assert_eq!(s.link("cap-1", "meeting:a").unwrap(), None);
    assert_eq!(
        s.link("cap-1", PERSONAL_ID).unwrap().as_deref(),
        Some("meeting:a")
    );
    assert_eq!(s.note_of("cap-1").unwrap().as_deref(), Some(PERSONAL_ID));
    assert_eq!(s.unlink("cap-1").unwrap().as_deref(), Some(PERSONAL_ID));
    assert_eq!(s.unlink("cap-1").unwrap(), None);

    assert_eq!(
        s.link("bad\nid", "meeting:a").unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        s.link("cap-2", "unknown:x").unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        s.begin("unknown:x", 100).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(s.unlink("").unwrap_err().kind(), ErrorKind::InvalidData);
}

#[test]
fn pictures_of_sorts_by_time_and_missing_notes_or_captures_never_lose_links() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    s.link("late", "meeting:a").unwrap();
    s.link("early", "meeting:a").unwrap();
    s.link("gone-capture", "meeting:a").unwrap();
    s.link("orphan", "meeting:deleted").unwrap();

    let captures = vec![
        capture("late", 300, "Late"),
        capture("early", 100, "Early"),
        capture("orphan", 200, "Orphan"),
        capture("free", 50, "Free"),
    ];
    let loaded = s.load().unwrap();

    let pics: Vec<&str> = loaded
        .pictures_of("meeting:a", &captures)
        .into_iter()
        .map(|c| c.data.id.as_str())
        .collect();
    assert_eq!(pics, vec!["early", "late"]);

    let known = HashSet::from(["meeting:a".to_owned()]);
    let unlinked: Vec<&str> = loaded
        .unlinked_captures(&captures, &known)
        .into_iter()
        .map(|c| c.data.id.as_str())
        .collect();
    assert_eq!(unlinked, vec!["free", "orphan"]);

    assert_eq!(loaded.note_of("orphan"), Some("meeting:deleted"));
    assert_eq!(loaded.note_of("gone-capture"), Some("meeting:a"));

    let restored = HashSet::from(["meeting:a".to_owned(), "meeting:deleted".to_owned()]);
    let unlinked_after: Vec<&str> = loaded
        .unlinked_captures(&captures, &restored)
        .into_iter()
        .map(|c| c.data.id.as_str())
        .collect();
    assert_eq!(unlinked_after, vec!["free"]);
}

#[test]
fn unknown_keys_and_entries_survive_save() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let path = s.path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let raw = json!({
        "futureFlag": true,
        "links": {
            "existing": "meeting:a",
            "futureEntry": {"note": "meeting:b", "pin": 2}
        },
        "waiting": {
            "note_id": "meeting:a",
            "pressed_at_ms": 123,
            "futureWait": "keep"
        }
    });
    fs::write(&path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

    s.link("added", "meeting:c").unwrap();
    let after: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(after["futureFlag"], json!(true));
    assert_eq!(after["links"]["existing"], json!("meeting:a"));
    assert_eq!(after["links"]["added"], json!("meeting:c"));
    assert_eq!(
        after["links"]["futureEntry"],
        json!({"note": "meeting:b", "pin": 2})
    );
    assert_eq!(after["waiting"]["futureWait"], json!("keep"));

    assert_eq!(
        s.link("futureEntry", "meeting:d").unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        s.unlink("futureEntry").unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn damaged_file_returns_error_and_stays_byte_for_byte_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let path = s.path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    for payload in [
        b"{not json".as_slice(),
        b"[]".as_slice(),
        br#"{"links":"wrong"}"#.as_slice(),
        br#"{"links":{},"waiting":{"note_id":"meeting:a"}}"#.as_slice(),
    ] {
        fs::write(&path, payload).unwrap();
        assert_eq!(s.load().unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(
            s.begin("meeting:a", 1).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(s.cancel().unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(s.arrive(&[]).unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(
            s.link("cap", "meeting:a").unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(s.unlink("cap").unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap().as_slice(), payload);
    }
}

#[test]
fn links_are_bounded_while_replacement_still_works() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let path = s.path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    let mut links = Map::new();
    for i in 0..MAX_LINKS {
        links.insert(format!("c-{i}"), Value::String("meeting:a".to_owned()));
    }
    let full = json!({ "links": links });
    fs::write(&path, serde_json::to_vec(&full).unwrap()).unwrap();

    assert_eq!(
        s.link("overflow", "meeting:a").unwrap_err().kind(),
        ErrorKind::Other
    );
    assert_eq!(
        s.link("c-0", "meeting:b").unwrap().as_deref(),
        Some("meeting:a")
    );
    assert_eq!(s.load().unwrap().links_len(), MAX_LINKS);
}

#[test]
fn concurrent_handles_preserve_every_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let workers = 2_usize;
    let per_worker = 20_usize;

    thread::scope(|scope| {
        for w in 0..workers {
            let root = root.clone();
            scope.spawn(move || {
                let handle = NotePicturesStore::new(root);
                for i in 0..per_worker {
                    handle
                        .link(&format!("cap-{w}-{i}"), "meeting:shared")
                        .unwrap();
                }
            });
        }
    });

    let loaded = store(&dir).load().unwrap();
    assert_eq!(loaded.links_len(), workers * per_worker);
    for w in 0..workers {
        for i in 0..per_worker {
            assert_eq!(
                loaded.note_of(&format!("cap-{w}-{i}")),
                Some("meeting:shared")
            );
        }
    }
}

#[test]
fn recording_presses_survive_restart_and_commit_or_discard_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);

    s.begin_recording("100-1", 10_000).unwrap();
    assert_eq!(
        s.arrive(&[capture("pic-1", 10_100, "part 1")]).unwrap(),
        ArriveOutcome::Recorded {
            capture_id: "pic-1".to_owned(),
            recording_id: "100-1".to_owned(),
        }
    );
    assert_eq!(s.note_of("pic-1").unwrap(), None);

    s.begin_recording("100-1", 20_000).unwrap();
    assert_eq!(
        s.arrive(&[
            capture("pic-1", 20_050, "already"),
            capture("pic-2", 20_200, "part 2")
        ])
        .unwrap(),
        ArriveOutcome::Recorded {
            capture_id: "pic-2".to_owned(),
            recording_id: "100-1".to_owned(),
        }
    );

    let reopened = NotePicturesStore::new(dir.path().to_path_buf());
    assert_eq!(
        reopened.load().unwrap().pending_captures_of("100-1"),
        &["pic-1".to_owned(), "pic-2".to_owned()]
    );
    let committed = reopened.commit_recording("100-1", "meeting:100-1").unwrap();
    assert_eq!(committed, vec!["pic-1", "pic-2"]);
    assert_eq!(
        reopened.note_of("pic-1").unwrap().as_deref(),
        Some("meeting:100-1")
    );
    assert_eq!(
        reopened.note_of("pic-2").unwrap().as_deref(),
        Some("meeting:100-1")
    );

    reopened.begin_recording("200-1", 30_000).unwrap();
    reopened
        .arrive(&[capture("pic-3", 30_100, "discarded")])
        .unwrap();
    reopened.begin_recording("200-1", 31_000).unwrap();
    assert_eq!(reopened.discard_recording("200-1").unwrap(), 1);
    assert_eq!(reopened.note_of("pic-3").unwrap(), None);
    assert_eq!(reopened.load().unwrap().waiting(), None);
}

#[test]
fn older_store_file_without_pending_recordings_loads_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let s = store(&dir);
    let path = s.path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let raw = json!({
        "futureFlag": 7,
        "links": { "old-cap": "meeting:1" }
    });
    fs::write(&path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();

    let loaded = s.load().unwrap();
    assert_eq!(loaded.note_of("old-cap"), Some("meeting:1"));
    assert!(loaded.pending_captures_of("any").is_empty());

    s.begin_recording("rec-1", 500).unwrap();
    s.discard_recording("rec-1").unwrap();
    let after: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(after["futureFlag"], json!(7));
    assert_eq!(after["links"]["old-cap"], json!("meeting:1"));
    assert!(after.get("pending_recordings").is_none());
}
