use super::*;

#[test]
fn worker_launch_failure_is_returned_with_durable_admission() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = settings_fixture();
    let mut generation_at_launch = None;

    let submission = submit_in(
        &root.0,
        meetings,
        ID,
        Request::MakeNotes,
        false,
        &settings,
        || {
            queue::start_worker_in(&root.0, meetings, i64::MAX, || {
                let row = queue::read(&root.0, ID).unwrap().unwrap();
                assert!(matches!(row.state, JobState::Queued));
                generation_at_launch = row.generation;
                Err(std::io::Error::other("fixture launch failure"))
            })
        },
    )
    .unwrap();

    let Admission::Queued(generation) = submission.admission else {
        panic!("expected a newly queued generation");
    };
    assert_eq!(generation_at_launch.as_ref(), Some(&generation));
    assert_eq!(
        submission.wake.unwrap_err().to_string(),
        "fixture launch failure"
    );
    let row = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(row.generation, Some(generation));
    assert!(matches!(row.state, JobState::Queued));
}

#[test]
fn repeated_submission_identifies_the_existing_row_without_rewriting_it() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = settings_fixture();
    let submit = || {
        submit_in(
            &root.0,
            meetings,
            ID,
            Request::MakeNotes,
            false,
            &settings,
            || Ok(()),
        )
    };
    let path = root.0.join("local/notes-jobs").join(format!("{ID}.json"));
    let Admission::Queued(generation) = submit().unwrap().admission else {
        panic!("expected a newly queued generation");
    };
    let original = fs::read(&path).unwrap();
    assert_eq!(
        submit().unwrap().admission,
        Admission::Existing(Some(generation))
    );
    assert_eq!(fs::read(&path).unwrap(), original);

    let mut legacy: serde_json::Value = serde_json::from_slice(&original).unwrap();
    legacy.as_object_mut().unwrap().remove("generation");
    store_io::write(&path, &legacy).unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(submit().unwrap().admission, Admission::Existing(None));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn explicit_retry_skips_a_different_revision_even_when_the_job_appears_under_lock() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let settings = settings_fixture();
    let submit = || {
        queue::enqueue_request(
            &root.0,
            folder.parent().unwrap(),
            ID,
            Some(Request::TryAgain),
            &settings,
            false,
        )
        .unwrap()
    };
    assert!(matches!(submit(), Admission::Queued(_)));
    let path = queue::job_path(&root.0, ID);
    let original = fs::read(&path).unwrap();
    fs::write(folder.join("transcript.ndjson"), b"changed input").unwrap();
    assert_eq!(submit(), Admission::Skipped);
    assert_eq!(fs::read(&path).unwrap(), original);

    let mut finished = queue::read(&root.0, ID).unwrap().unwrap();
    finished.state = JobState::Empty;
    store_io::write(&path, &finished).unwrap();
    queue::ON_ADMISSION_LOCK.set(Some(Box::new({
        let path = path.clone();
        let original = original.clone();
        move || fs::write(path, original).unwrap()
    })));
    assert_eq!(submit(), Admission::Skipped);
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn preserved_summary_is_existing_until_regeneration_queues_a_new_generation() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = settings_fixture();
    let summary_path = folder.join("english-summary.json");
    let published = summary();
    fs::write(&summary_path, &published).unwrap();
    let submit = |mode, confirmed| {
        submit_in(&root.0, meetings, ID, mode, confirmed, &settings, || Ok(())).unwrap()
    };

    assert_eq!(
        submit(Request::MakeNotes, false).admission,
        Admission::Existing(None)
    );
    let row = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(matches!(row.state, JobState::Done { .. }));

    let Admission::Queued(generation) = submit(Request::TryAgain, true).admission else {
        panic!("expected a newly queued generation");
    };
    let row = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(row.generation, Some(generation));
    assert!(matches!(row.state, JobState::Queued));
    assert_eq!(fs::read_to_string(summary_path).unwrap(), published);
}

#[test]
fn explicit_request_replaces_a_blank_summary_and_keeps_an_unreadable_one() {
    for (saved, queued) in [
        (r#"{"title":"Library open house"}"#, true),
        (
            r#"{"title":"Library open house","context":["Doors open at ten."]}"#,
            false,
        ),
        ("keep existing", false),
    ] {
        let root = Temp::new();
        let folder = meeting(&root.0, PRIVATE);
        let meetings = folder.parent().unwrap();
        let settings = settings_fixture();
        let path = folder.join("english-summary.json");
        fs::write(&path, saved).unwrap();

        let automatic =
            queue::enqueue_request(&root.0, meetings, ID, None, &settings, false).unwrap();
        assert_eq!(automatic, Admission::Existing(None), "{saved}");
        let admission = queue::enqueue_request(
            &root.0,
            meetings,
            ID,
            Some(Request::MakeNotes),
            &settings,
            false,
        )
        .unwrap();

        assert_eq!(matches!(admission, Admission::Queued(_)), queued, "{saved}");
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        if queued {
            let mut fake = Fake::new(vec![Ok(summary()), Ok(sorted())]);
            drain(&root.0, &settings, &mut fake);
            let notes: crate::core::Summary =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(notes.todo.len(), 1);
        }
    }
}

#[test]
fn rejected_submission_leaves_no_queue_row_and_never_wakes_the_worker() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = settings_fixture();
    fs::write(folder.join("manifest.json"), br#"{"status":"recording"}"#).unwrap();

    let submission = submit_in(
        &root.0,
        meetings,
        ID,
        Request::MakeNotes,
        false,
        &settings,
        || {
            panic!("rejected submission tried to wake the worker");
        },
    );

    assert!(submission.is_err());
    assert!(queue::read(&root.0, ID).unwrap().is_none());
}

fn assert_skipped(root: &Path, meetings: &Path, mode: Option<Request>, settings: &NotesSettings) {
    assert_eq!(
        queue::enqueue_request(root, meetings, ID, mode, settings, false).unwrap(),
        Admission::Skipped
    );
    assert!(queue::read(root, ID).unwrap().is_none());
}

#[test]
fn suppressed_meeting_skips_admission() {
    use crate::core::meeting_delete::{Eligibility, Storage, suppressed_ids};

    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let state = root.0.join("state");
    fs::create_dir(&state).unwrap();
    let storage = Storage::new(meetings, &state).unwrap();
    storage
        .delete(
            ID,
            "Synthetic meeting".into(),
            1793946600000,
            |_| Ok(Eligibility::Ready),
            |_| Ok(()),
        )
        .unwrap();
    assert!(suppressed_ids(&state).unwrap().contains(ID));
    assert_skipped(
        &state,
        meetings,
        Some(Request::MakeNotes),
        &settings_fixture(),
    );
}

#[test]
fn held_physical_part_skips_admission() {
    use crate::core::meeting_parts::Meeting;

    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let mut session = Meeting::begin(&root.0, ID, 1793946600000).unwrap();
    session.pause(&root.0).unwrap();
    assert_skipped(
        &root.0,
        folder.parent().unwrap(),
        Some(Request::MakeNotes),
        &settings_fixture(),
    );
}

#[test]
fn notes_off_skips_automatic_admission() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    let settings = NotesSettings {
        engine: "off".into(),
        ..settings_fixture()
    };
    assert!(
        queue::enqueue_request(
            &root.0,
            meetings,
            ID,
            Some(Request::MakeNotes),
            &settings,
            false
        )
        .is_err()
    );
    assert_skipped(&root.0, meetings, None, &settings);
}

#[test]
fn short_recording_skips_automatic_admission() {
    use crate::core::recording_guard::{Eligibility, eligibility};

    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let meetings = folder.parent().unwrap();
    fs::write(
        folder.join("transcript.ndjson"),
        r#"{"text":"Short call."}"#,
    )
    .unwrap();
    assert_eq!(
        eligibility(&root.0, meetings, ID).unwrap(),
        Eligibility::Short
    );
    assert_skipped(&root.0, meetings, None, &settings_fixture());
}

#[test]
fn failed_enqueue_leaves_a_contended_generate_failure_retryable() {
    use crate::core::meeting_parts::{self, Meeting, Phase};
    use std::{io, sync::mpsc, thread};

    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    let mut session = Meeting::begin(&root.0, ID, 1793946600000).unwrap();
    session
        .prepare_notes(&root.0, folder.parent().unwrap())
        .unwrap();
    let retry = || meeting_parts::pause_failed_submission(&root.0, ID, 1);
    thread::scope(|scope| {
        let (claimed, held) = mpsc::channel();
        let (release, proceed) = mpsc::channel();
        let state = &root.0;
        let submit = scope.spawn(move || {
            queue::ON_ADMISSION_LOCK.set(Some(Box::new(move || {
                claimed.send(()).unwrap();
                proceed.recv().unwrap();
            })));
            queue::enqueue_request(
                state,
                &meeting_parts::inputs(state),
                ID,
                Some(Request::RedoTasks),
                &settings_fixture(),
                false,
            )
        });
        held.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(retry().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        release.send(()).unwrap();
        assert!(submit.join().unwrap().is_err());
    });
    assert!(queue::read(&root.0, ID).unwrap().is_none());
    assert_eq!(retry().unwrap().unwrap().phase, Phase::Paused);
}

#[test]
fn combined_contention_keeps_generate_failure_retryable() {
    use crate::core::meeting_parts::{self, Meeting, Phase};
    use std::io::ErrorKind;

    let root = Temp::new();
    let state = &root.0;
    let folder = meeting(state, PRIVATE);
    let mut session = Meeting::begin(state, ID, 1793946600000).unwrap();
    session
        .prepare_notes(state, folder.parent().unwrap())
        .unwrap();
    let record = state.join("local/meeting-parts").join(format!("{ID}.json"));
    let before = fs::read(&record).unwrap();
    let saved = || meeting_parts::read(state, ID).unwrap().unwrap();
    assert_eq!(saved().phase, Phase::Ended);
    let reconcile = || meeting_parts::pause_failed_submission(state, ID, 1);
    {
        let _record = store_io::lock(&record.with_extension("lock")).unwrap();
        let _job = queue::try_job_claim(state, ID).unwrap();
        assert_eq!(reconcile().unwrap_err().kind(), ErrorKind::WouldBlock);
        assert_eq!(fs::read(&record).unwrap(), before);
    }
    let inputs = meeting_parts::inputs(state);
    assert!(!queue::accepted(state, &inputs, ID).unwrap());
    assert_eq!(reconcile().unwrap().unwrap().phase, Phase::Paused);
    assert_eq!(saved().phase, Phase::Paused);
}

#[test]
fn keeping_notes_ends_a_retry_that_would_replace_them() {
    let root = Temp::new();
    let folder = meeting(&root.0, PRIVATE);
    fs::write(
        folder.join("english-summary.json"),
        r#"{"title":"Map","verify":["Print the map"]}"#,
    )
    .unwrap();
    let meetings = folder.parent().unwrap();
    queue::regenerate_in(&root.0, meetings, ID, &settings_fixture()).unwrap();
    assert!(queue::read(&root.0, ID).unwrap().unwrap().replace_summary);
    let retry = fs::read_to_string(queue::job_path(&root.0, ID)).unwrap();
    queue::put_back(&root.0, &folder, ID, Some(&retry), true).unwrap();
    let job = queue::read(&root.0, ID).unwrap().unwrap();
    assert!(matches!(job.state, JobState::Done { .. }));
    assert!(!job.replace_summary);
}

fn prepared_aggregate(root: &Path, ended_in_hex: bool) -> PathBuf {
    use crate::core::meeting_parts::{self, Meeting};
    use crate::core::recording_guard::{Eligibility, eligibility};

    let first = meeting(root, PRIVATE);
    let hex = first.parent().unwrap();
    let second = "1793947600000-456";
    fs::create_dir_all(hex.join(second)).unwrap();
    for name in ["manifest.json", "transcript.ndjson"] {
        fs::copy(first.join(name), hex.join(second).join(name)).unwrap();
    }
    let mut session = Meeting::begin(root, ID, 1793946600000).unwrap();
    session.pause(root).unwrap();
    session.resume(root, second, 1793947600000).unwrap();
    if ended_in_hex {
        session = meeting_parts::end_in_hex(root, ID, second)
            .unwrap()
            .unwrap();
    }
    session.prepare_notes(root, hex).unwrap();
    let inputs = meeting_parts::inputs(root);
    assert_eq!(
        eligibility(root, &inputs, ID).unwrap(),
        Eligibility::Eligible
    );
    inputs
}

#[test]
fn ordinary_aggregate_skips_automatic_admission() {
    let root = Temp::new();
    let inputs = prepared_aggregate(&root.0, false);
    assert_skipped(&root.0, &inputs, None, &settings_fixture());
}

#[test]
fn explicit_request_recovers_legacy_automatic_aggregate() {
    let root = Temp::new();
    let inputs = prepared_aggregate(&root.0, false);
    let settings = settings_fixture();
    let submit = || {
        queue::enqueue_request(
            &root.0,
            &inputs,
            ID,
            Some(Request::MakeNotes),
            &settings,
            false,
        )
        .unwrap()
    };
    let first = submit();
    let mut legacy = queue::read(&root.0, ID).unwrap().unwrap();
    legacy.request = None;
    store_io::write(&queue::job_path(&root.0, ID), &legacy).unwrap();

    let admission = submit();
    assert_ne!(admission, first);
    let Admission::Queued(generation) = admission else {
        panic!("legacy row blocked Generate notes");
    };
    let saved = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(saved.generation, Some(generation));
    assert_eq!(saved.request, Some(Request::MakeNotes));
    let mut ready = false;
    queue::start_worker_in(&root.0, &root.0.join("meetings"), i64::MAX, || {
        ready = true;
        Ok(())
    })
    .unwrap();
    assert!(ready);
}

#[test]
fn ended_in_hex_aggregate_accepts_automatic_admission() {
    let root = Temp::new();
    let inputs = prepared_aggregate(&root.0, true);
    let admission =
        queue::enqueue_request(&root.0, &inputs, ID, None, &settings_fixture(), false).unwrap();
    assert!(matches!(admission, Admission::Queued(_)));
    assert!(queue::read(&root.0, ID).unwrap().unwrap().request.is_none());
}

#[test]
fn short_override_restores_prior_job_when_keep_in_fails() {
    let root = Temp::new();
    let inputs = prepared_aggregate(&root.0, false);
    let settings = settings_fixture();
    let path = queue::job_path(&root.0, ID);
    queue::enqueue_request(
        &root.0,
        &inputs,
        ID,
        Some(Request::MakeNotes),
        &settings,
        false,
    )
    .unwrap();
    let mut job = queue::read(&root.0, ID).unwrap().unwrap();
    job.state = JobState::HelperLimit { exit: Some(1) };
    job.attempts = 2;
    job.transient_deferrals = 1;
    job.next_try_at = Some(1_793_946_900_000);
    job.helper = Some(Helper::Claude);
    job.model = "claude-test".into();
    job.instructions = "Prior instructions".into();
    job.updated_at = 1_793_946_700_000;
    job.message = "Claude limit reached".into();
    job.sorting_pending = true;
    job.transcript_revision = Some("prior-transcript-rev".into());
    job.replace_summary = true;
    store_io::write(&path, &job).unwrap();
    let before = serde_json::to_value(&job).unwrap();

    let guard_path = root
        .0
        .join("local/recording-guard")
        .join(format!("{ID}.json"));
    fs::create_dir_all(guard_path.parent().unwrap()).unwrap();
    fs::write(&guard_path, b"invalid").unwrap();

    let error = queue::enqueue_short(&root.0, ID, &settings).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    let after = queue::read(&root.0, ID).unwrap().unwrap();
    assert_eq!(serde_json::to_value(&after).unwrap(), before);
}

#[test]
fn short_override_removes_new_job_when_keep_in_fails_without_prior_row() {
    let root = Temp::new();
    prepared_aggregate(&root.0, false);
    let settings = settings_fixture();
    let path = queue::job_path(&root.0, ID);
    assert!(!path.exists());

    let guard_path = root
        .0
        .join("local/recording-guard")
        .join(format!("{ID}.json"));
    fs::create_dir_all(guard_path.parent().unwrap()).unwrap();
    fs::write(&guard_path, b"invalid").unwrap();

    let error = queue::enqueue_short(&root.0, ID, &settings).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(!path.exists());
    assert!(queue::read(&root.0, ID).unwrap().is_none());
}
