use super::*;
use crate::core::{meeting_delete::Eligibility, meeting_parts::Meeting};

const FIRST: &str = "100-1";
const SECOND: &str = "200-2";
const OTHER: &str = "300-3";
const DEADLINE: i64 = 30_100;

fn stop(part_id: &str, generation: u64) -> Stop {
    Stop {
        aggregate_id: FIRST.into(),
        part_id: part_id.into(),
        generation,
    }
}

#[test]
fn reopened_stop_keeps_its_deadline_and_intent() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    Meeting::begin(root, FIRST, 100).unwrap();
    assert_eq!(reopen(root, FIRST, FIRST).unwrap(), None);

    let stop = stop(FIRST, 1);
    let saved = record_stop(root, stop.clone(), NotesIntent::Generate, DEADLINE)
        .unwrap()
        .unwrap();
    assert_eq!(saved.stop, stop);
    assert_eq!(saved.wait, Wait::Waiting);
    assert_eq!(saved.notes, NotesIntent::Generate);
    let reopened = reopen(root, FIRST, FIRST).unwrap().unwrap();
    assert_eq!(reopened.wait, Wait::NeedsRecheck);
    assert_eq!(reopened.deadline_unix_ms, DEADLINE);
    assert_eq!(reopened.notes, NotesIntent::Generate);
    assert_eq!(
        record_stop(root, stop.clone(), NotesIntent::Pause, DEADLINE + 90_000).unwrap(),
        Some(saved)
    );

    set_wait(root, &stop, Wait::TimedOut).unwrap();
    for late_outcome in [Wait::Waiting, Wait::NeedsRecheck, Wait::Completed] {
        set_wait(root, &stop, late_outcome).unwrap();
        assert_eq!(
            reopen(root, FIRST, FIRST).unwrap().unwrap().wait,
            Wait::TimedOut
        );
    }
    set_wait(root, &stop, Wait::Cancelled).unwrap();
    set_wait(root, &stop, Wait::Completed).unwrap();
    let reopened = reopen(root, FIRST, FIRST).unwrap().unwrap();
    assert_eq!(reopened.wait, Wait::Cancelled);
    assert_eq!(reopened.notes, NotesIntent::Generate);
    assert_eq!(reopened.deadline_unix_ms, DEADLINE);
}

#[test]
fn stale_and_unowned_stops_cannot_change_a_receipt() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut meeting = Meeting::begin(root, FIRST, 100).unwrap();
    meeting.resume(root, SECOND, 200).unwrap();
    Meeting::begin(root, OTHER, 300).unwrap();
    let old = stop(SECOND, 1);
    let new = stop(SECOND, 2);
    record_stop(root, old.clone(), NotesIntent::Pause, DEADLINE).unwrap();
    let current = record_stop(root, new.clone(), NotesIntent::Generate, DEADLINE + 1)
        .unwrap()
        .unwrap();

    assert_eq!(set_wait(root, &old, Wait::Cancelled).unwrap(), None);
    assert_eq!(
        record_stop(root, old, NotesIntent::Pause, DEADLINE).unwrap(),
        None
    );
    assert_eq!(
        record_stop(root, stop(OTHER, 3), NotesIntent::Generate, DEADLINE).unwrap(),
        None
    );
    assert_eq!(reopen(root, OTHER, OTHER).unwrap(), None);
    let first = stop(FIRST, 1);
    record_stop(root, first.clone(), NotesIntent::Pause, DEADLINE).unwrap();
    set_wait(root, &first, Wait::Cancelled).unwrap();
    let first_saved = reopen(root, FIRST, FIRST).unwrap().unwrap();
    assert_eq!(first_saved.wait, Wait::Cancelled);
    assert_eq!(first_saved.notes, NotesIntent::Pause);
    assert_eq!(
        record_stop(root, new, NotesIntent::Generate, DEADLINE).unwrap(),
        Some(current)
    );
}

#[test]
fn publication_failure_keeps_the_previous_receipt() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    Meeting::begin(root, FIRST, 100).unwrap();
    let fail_replace = |stage| match stage {
        store_io::WriteStage::Replace => Err(io::ErrorKind::PermissionDenied.into()),
        _ => Ok(()),
    };
    let first = stop(FIRST, 1);
    let next = stop(FIRST, 2);
    assert_eq!(
        record_stop_checked(
            root,
            first.clone(),
            NotesIntent::Pause,
            DEADLINE,
            fail_replace
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(reopen(root, FIRST, FIRST).unwrap(), None);
    record_stop(root, first.clone(), NotesIntent::Pause, DEADLINE).unwrap();
    let saved = reopen(root, FIRST, FIRST).unwrap();
    assert_eq!(
        record_stop_checked(
            root,
            next,
            NotesIntent::Generate,
            DEADLINE + 1,
            fail_replace
        )
        .unwrap_err()
        .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(reopen(root, FIRST, FIRST).unwrap(), saved);
}

#[test]
fn receipt_follows_aggregate_through_recycle_and_restore() {
    let fixture = tempfile::tempdir().unwrap();
    let state = fixture.path().join("state");
    let hex = fixture.path().join("hex");
    let mut meeting = Meeting::begin(&state, FIRST, 100).unwrap();
    meeting.resume(&state, SECOND, 200).unwrap();
    meeting.pause(&state).unwrap();
    for part in [FIRST, SECOND] {
        store_io::write(
            &hex.join(part).join("manifest.json"),
            &serde_json::json!({}),
        )
        .unwrap();
    }
    let stop = stop(SECOND, 2);
    record_stop(&state, stop.clone(), NotesIntent::Generate, DEADLINE).unwrap();
    set_wait(&state, &stop, Wait::Cancelled).unwrap();
    let saved = reopen(&state, FIRST, SECOND).unwrap().unwrap();
    let input = meeting_parts::inputs(&state).join(FIRST);
    let receipt = input.join(format!("completion-{SECOND}.json"));
    assert!(receipt.is_file());

    let storage = meeting_delete::Storage::new(&hex, &state).unwrap();
    let transaction = storage
        .delete(
            FIRST,
            "Synthetic meeting".into(),
            500,
            |_| Ok(Eligibility::Ready),
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(reopen(&state, FIRST, SECOND).unwrap(), None);
    assert_eq!(set_wait(&state, &stop, Wait::Completed).unwrap(), None);
    assert_eq!(
        record_stop(&state, stop, NotesIntent::Pause, DEADLINE).unwrap(),
        None
    );
    assert!(!input.try_exists().unwrap());

    storage.restore(&transaction).unwrap();
    assert!(receipt.is_file());
    assert_eq!(reopen(&state, FIRST, SECOND).unwrap(), Some(saved));
}

#[test]
fn old_receipt_without_summary_pending_loads_as_no_request() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    Meeting::begin(root, FIRST, 100).unwrap();
    let path = meeting_parts::inputs(root)
        .join(FIRST)
        .join(format!("completion-{FIRST}.json"));
    let legacy = serde_json::json!({
        "stop": {
            "aggregate_id": FIRST,
            "part_id": FIRST,
            "generation": 1
        },
        "notes": "Generate",
        "deadline_unix_ms": DEADLINE,
        "wait": "Waiting"
    });
    store_io::write(&path, &legacy).unwrap();

    let loaded = reopen(root, FIRST, FIRST).unwrap().unwrap();
    assert_eq!(loaded.notes, NotesIntent::Generate);
    assert_eq!(loaded.wait, Wait::NeedsRecheck);
    assert!(!loaded.summary_pending);
    assert!(pending_summaries(root).unwrap().is_empty());
}

#[test]
fn summary_pending_clears_once_and_stays_cleared_on_cancel_or_duplicate() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    Meeting::begin(root, FIRST, 100).unwrap();
    Meeting::begin(root, OTHER, 300).unwrap();

    let generate = stop(FIRST, 1);
    let saved = record_stop(root, generate.clone(), NotesIntent::Generate, DEADLINE)
        .unwrap()
        .unwrap();
    assert!(saved.summary_pending);

    let pause = Stop {
        aggregate_id: OTHER.into(),
        part_id: OTHER.into(),
        generation: 1,
    };
    let paused = record_stop(root, pause, NotesIntent::Pause, DEADLINE)
        .unwrap()
        .unwrap();
    assert!(!paused.summary_pending);

    let pending = pending_summaries(root).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].stop, generate);

    let cleared = clear_summary(root, &generate).unwrap().unwrap();
    assert!(!cleared.summary_pending);
    assert!(pending_summaries(root).unwrap().is_empty());

    let duplicate = record_stop(root, generate, NotesIntent::Generate, DEADLINE)
        .unwrap()
        .unwrap();
    assert!(!duplicate.summary_pending);
    assert!(pending_summaries(root).unwrap().is_empty());

    let cancelled = stop(FIRST, 2);
    record_stop(root, cancelled.clone(), NotesIntent::Generate, DEADLINE + 1)
        .unwrap()
        .unwrap();
    assert_eq!(pending_summaries(root).unwrap().len(), 1);
    set_wait(root, &cancelled, Wait::Cancelled)
        .unwrap()
        .unwrap();
    assert!(!reopen(root, FIRST, FIRST).unwrap().unwrap().summary_pending);
    assert!(pending_summaries(root).unwrap().is_empty());
}

#[test]
fn a_damaged_meeting_does_not_hide_another_pending_summary() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    Meeting::begin(root, FIRST, 100).unwrap();
    Meeting::begin(root, OTHER, 300).unwrap();
    let generate = stop(FIRST, 1);
    record_stop(root, generate.clone(), NotesIntent::Generate, DEADLINE)
        .unwrap()
        .unwrap();
    let damaged = root.join(format!("local/meeting-parts/{OTHER}.json"));
    std::fs::write(&damaged, "{").unwrap();

    let pending = pending_summaries(root).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].stop, generate);
    assert_eq!(std::fs::read(&damaged).unwrap(), b"{");
}

#[test]
fn an_unreadable_parts_folder_is_not_reported_as_nothing_pending() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    std::fs::create_dir_all(root.join("local")).unwrap();
    std::fs::write(root.join("local/meeting-parts"), "").unwrap();

    assert!(pending_summaries(root).is_err());
}
