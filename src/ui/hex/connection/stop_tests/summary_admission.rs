use super::*;
use crate::ui::{ai_notes::Completion, live::Phase};
use sidenote::core::{
    self, meeting_parts,
    notes::{self, Admission, JobState, Request, Submission},
};
use std::{fs, io};

const ID: &str = "100-1";

fn enable_app_notes(state: &mut State) {
    fs::write(core::state_dir().join("config.json"), SUMMARY_APP_CONFIG).unwrap();
    state.ai_notes.settings = Some(notes::settings().unwrap());
}

fn catalog_request(state: &mut State, mode: Request) -> Event {
    state.request_notes(ID.into(), mode);
    next_notes_reply(state)
}

pub(super) fn next_notes_reply(state: &State) -> Event {
    assert!(state.ai_notes.pending.is_some());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("catalog admission result");
        if matches!(&event, Event::AiNotes { .. }) {
            return event;
        }
    }
}

fn admission(event: &Event) -> &Admission {
    let Event::AiNotes {
        result: Ok(Completion::Requested(id, submission)),
        ..
    } = event
    else {
        panic!("expected a catalog admission receipt");
    };
    assert_eq!(id, ID);
    &submission.admission
}

fn prepare() {
    let root = core::state_dir();
    meeting_parts::read(&root, ID)
        .unwrap()
        .unwrap()
        .prepare_notes(&root, &core::meetings_dir())
        .unwrap();
}

fn set_job_state(state: &str) {
    let path = core::state_dir().join(format!("local/notes-jobs/{ID}.json"));
    let mut job: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    job["state"] = json!(state);
    fs::write(path, serde_json::to_vec(&job).unwrap()).unwrap();
}

#[test]
fn catalog_acknowledgement_keeps_a_job_that_completed_before_the_reply() {
    if isolated_api_test(
        "summary_admission::catalog_acknowledgement_keeps_a_job_that_completed_before_the_reply",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    let reply = catalog_request(&mut state, Request::MakeNotes);
    assert!(matches!(admission(&reply), Admission::Queued(_)));
    set_job_state("empty");

    state.apply_event(reply);

    assert_eq!(state.ai_notes.jobs[ID].state, JobState::Empty);
}

#[test]
fn old_catalog_acknowledgement_cannot_change_a_durable_replacement() {
    if isolated_api_test(
        "summary_admission::old_catalog_acknowledgement_cannot_change_a_durable_replacement",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    let old = catalog_request(&mut state, Request::MakeNotes);
    set_job_state("bad_output");

    let mut other = State::new();
    enable_app_notes(&mut other);
    let replacement = catalog_request(&mut other, Request::TryAgain);
    assert!(matches!(admission(&replacement), Admission::Queued(_)));
    assert_ne!(admission(&old), admission(&replacement));
    set_job_state("running");
    let claim = hold_job_claim();
    let current = notes::status_record(&core::state_dir(), ID).unwrap();
    let generation = current.generation.clone();
    state.ai_notes.jobs.insert(ID.into(), current);
    state.ai_notes.dismissed.insert(ID.into());

    state.apply_event(old);
    assert_eq!(state.ai_notes.jobs[ID].generation, generation);
    assert_eq!(state.ai_notes.jobs[ID].state, JobState::Running);
    assert!(state.ai_notes.dismissed.contains(ID));

    other.apply_event(replacement);
    assert_eq!(other.ai_notes.jobs[ID].generation, generation);
    assert_eq!(other.ai_notes.jobs[ID].state, JobState::Running);
    drop(claim);
}

#[test]
fn rejected_catalog_retry_preserves_the_earlier_admission() {
    if isolated_api_test(
        "summary_admission::rejected_catalog_retry_preserves_the_earlier_admission",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    let original = catalog_request(&mut state, Request::MakeNotes);
    let root = core::state_dir();
    let path = root.join(format!("local/notes-jobs/{ID}.json"));
    let before = fs::read(&path).unwrap();

    let mut other = State::new();
    other.ai_notes.settings = Some(notes::settings().unwrap());
    fs::write(
        root.join("config.json"),
        r#"{"version":1,"notes":{"engine":"off"}}"#,
    )
    .unwrap();
    let failure = catalog_request(&mut other, Request::TryAgain);
    assert!(matches!(failure, Event::AiNotes { result: Err(_), .. }));
    other.apply_event(failure);
    state.apply_event(original);

    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(state.ai_notes.jobs[ID].state, JobState::Queued);
    assert_eq!(
        state.ai_notes.jobs[ID].generation,
        notes::status_record(&root, ID).unwrap().generation
    );
}

#[test]
fn overlapping_catalog_requests_report_busy_without_losing_the_first_reply() {
    if isolated_api_test(
        "summary_admission::overlapping_catalog_requests_report_busy_without_losing_the_first_reply",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    state.go_meetings();
    let first = catalog_request(&mut state, Request::MakeNotes);
    let Admission::Queued(generation) = admission(&first).clone() else {
        panic!("expected the first request to queue");
    };
    for (id, mode) in [(ID, Request::TryAgain), ("200-2", Request::MakeNotes)] {
        state.notice = None;
        state.request_notes(id.into(), mode);
        assert_eq!(
            state.notice.as_deref(),
            Some("Meeting summaries are busy. Try again in a moment.")
        );
        assert!(state.ai_notes.pending.is_some());
    }
    state.apply_event(first);
    assert!(state.ai_notes.pending.is_none());
    assert_eq!(state.ai_notes.jobs[ID].generation, Some(generation));
    assert_eq!(notes::status("200-2"), None);
}

#[test]
fn catalog_request_refuses_pending_jobs_for_another_revision() {
    if isolated_api_test(
        "summary_admission::catalog_request_refuses_pending_jobs_for_another_revision",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    state.go_meetings();
    let mut other = State::new();
    enable_app_notes(&mut other);
    let original = catalog_request(&mut other, Request::MakeNotes);
    assert!(matches!(admission(&original), Admission::Queued(_)));
    let path = core::state_dir().join(format!("local/notes-jobs/{ID}.json"));
    let mut job: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    job["input_revision"] = json!("previous-input");
    for pending in ["queued", "running"] {
        job["state"] = json!(pending);
        let before = serde_json::to_vec(&job).unwrap();
        fs::write(&path, &before).unwrap();
        state.notice = None;
        let reply = catalog_request(&mut state, Request::TryAgain);
        assert_eq!(admission(&reply), &Admission::Skipped);
        state.apply_event(reply);
        assert_eq!(
            state.notice.as_deref(),
            Some("The meeting summary was not queued.")
        );
        assert!(!state.ai_notes.jobs.contains_key(ID));
        assert_eq!(fs::read(&path).unwrap(), before);

        state.tasks.notice = None;
        state.publish_edit(crate::ui::edit_worker::Job::Redo { id: ID.into() });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let event = state
                .events_rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("task rebuild receipt");
            if matches!(event, Event::Edited(_)) {
                state.apply_event(event);
                break;
            }
        }
        assert_eq!(
            state.tasks.notice.as_deref(),
            Some("Tasks were not queued. Try again after the next refresh.")
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn suppressed_catalog_request_shows_that_the_summary_was_not_queued() {
    if isolated_api_test(
        "summary_admission::suppressed_catalog_request_shows_that_the_summary_was_not_queued",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    state.go_meetings();
    suppress_meeting();
    let reply = catalog_request(&mut state, Request::MakeNotes);
    assert_eq!(admission(&reply), &Admission::Skipped);

    state.apply_event(reply);

    assert_eq!(notes::status(ID), None);
    assert_eq!(
        state.notice.as_deref(),
        Some("The meeting summary was not queued.")
    );
    assert!(!state.ai_notes.jobs.contains_key(ID));
    assert_eq!(
        state.hex.notes_error.get(ID).copied(),
        Some("The meeting summary was not queued.")
    );
}

#[test]
fn skipped_catalog_reply_preserves_another_meetings_warning() {
    if isolated_api_test(
        "summary_admission::skipped_catalog_reply_preserves_another_meetings_warning",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    suppress_meeting();
    let reply = catalog_request(&mut state, Request::MakeNotes);
    assert_eq!(admission(&reply), &Admission::Skipped);
    state
        .hex
        .notes_error
        .insert("200-2".into(), "Previous summary warning.");

    state.hex.notes_error.insert(ID.into(), "Earlier warning.");
    state.apply_event(reply);

    assert_eq!(
        state.hex.notes_error.get(ID).copied(),
        Some("The meeting summary was not queued.")
    );
    assert_eq!(state.hex.notes_error.len(), 2);
    state.selected = Some("200-2".into());
    let mut rt = rune::Runtime::new(
        state,
        |s, _| {
            rune_kit::root(
                rune::col().children(error_bar(s, crate::ui::theme::palette(false))),
                Vec::new(),
            )
        },
        (900.0, 160.0),
        rune::Env::default(),
    );
    rt.settle_all();
    for (id, message) in [
        ("200-2", "Previous summary warning."),
        (ID, "The meeting summary was not queued."),
    ] {
        rt.update(|s, _| s.selected = Some(id.into()));
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(message))
        );
        let (x, y) = rt.find("hex-error-dismiss").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
        assert!(!rt.state.hex.notes_error.contains_key(id));
        assert!(rt.find("hex-error").is_none());
    }
    assert!(rt.state.hex.notes_error.is_empty());
}

fn suppress_meeting() {
    use sidenote::core::meeting_delete::{Eligibility, Storage, suppressed_ids};

    let root = core::state_dir();
    Storage::new(&core::meetings_dir(), &root)
        .unwrap()
        .delete(
            ID,
            "Synthetic meeting".into(),
            100,
            |_| Ok(Eligibility::Ready),
            |_| Ok(()),
        )
        .unwrap();
    assert!(suppressed_ids(&root).unwrap().contains(ID));
}

#[test]
fn catalog_acknowledgement_shows_worker_wake_failure_for_its_meeting() {
    if isolated_api_test(
        "summary_admission::catalog_acknowledgement_shows_worker_wake_failure_for_its_meeting",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    let mut reply = catalog_request(&mut state, Request::MakeNotes);
    let Event::AiNotes {
        result:
            Ok(Completion::Requested(
                id,
                Submission {
                    admission: Admission::Queued(generation),
                    wake,
                },
            )),
        ..
    } = &mut reply
    else {
        panic!("expected a queued catalog receipt");
    };
    assert_eq!(id, ID);
    let generation = generation.clone();
    *wake = Err(io::Error::other("synthetic wake failure"));

    state.apply_event(reply);

    assert_eq!(state.ai_notes.jobs[ID].generation, Some(generation));
    assert_eq!(state.ai_notes.jobs[ID].state, JobState::Queued);
    assert_eq!(
        state.hex.notes_error.get(ID).copied(),
        Some("Summary queued. The notes worker could not start.")
    );
}

#[test]
fn old_generate_failure_keeps_a_later_catalog_admission() {
    if isolated_api_test("summary_admission::old_generate_failure_keeps_a_later_catalog_admission")
    {
        return;
    }
    let (_api, mut state) = summary_fixture();
    capture_summary(&mut state, ID)();
    let failure = receive_summary_failure(&state, ID);
    let claim = hold_job_claim();
    state.apply_event(failure);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
    let (_, _, due) = state.deferred_notes_failures[ID];
    drop(claim);

    let mut other = State::new();
    enable_app_notes(&mut other);
    let replacement = catalog_request(&mut other, Request::TryAgain);
    assert!(matches!(admission(&replacement), Admission::Queued(_)));
    other.apply_event(replacement);
    assert!(!state.reconcile_failed_notes(due, &mut Tx::default()));
    assert!(state.deferred_notes_failures.is_empty());

    let saved = meeting_parts::read(&core::state_dir(), ID)
        .unwrap()
        .unwrap();
    assert_eq!(saved.phase, meeting_parts::Phase::Ended);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
    assert!(state.hex.notes_error.is_empty());
    assert_eq!(notes::status(ID), Some(JobState::Queued));
}

#[test]
fn generate_reply_clears_the_matching_list_refusal() {
    if isolated_api_test("summary_admission::generate_reply_clears_the_matching_list_refusal") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    enable_app_notes(&mut state);
    let submit = capture_summary(&mut state, ID);
    state.go_meetings();
    state.request_notes(ID.into(), Request::TryAgain);
    assert_eq!(
        state.notice.as_deref(),
        Some(crate::ui::ai_notes::SUMMARY_STARTING)
    );
    submit();
    let reply = state
        .events_rx
        .try_iter()
        .find(|event| matches!(event, Event::Hex(Msg::NotesRequested { .. })))
        .expect("Generate admission result");
    assert!(matches!(
        &reply,
        Event::Hex(Msg::NotesRequested {
            result: Ok(Some(_)),
            ..
        })
    ));
    state.apply_event(reply);
    assert!(!state.pending_notes_submissions.contains_key(ID));
    assert!(state.hex.summary_refusal.is_none());
    assert!(state.notice.is_none());
}

#[test]
fn generate_keeps_the_summary_queued_when_worker_wake_fails() {
    if isolated_api_test(
        "summary_admission::generate_keeps_the_summary_queued_when_worker_wake_fails",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    enable_app_notes(&mut state);
    capture_summary(&mut state, ID)();
    let mut reply = state
        .events_rx
        .try_iter()
        .find(|event| matches!(event, Event::Hex(Msg::NotesRequested { .. })))
        .expect("Generate admission result");
    let Event::Hex(Msg::NotesRequested {
        result:
            Ok(Some(Submission {
                admission: Admission::Queued(generation),
                wake,
            })),
        ..
    }) = &mut reply
    else {
        panic!("expected a queued Generate receipt");
    };
    let generation = generation.clone();
    *wake = Err(io::Error::other("synthetic wake failure"));

    state.apply_event(reply);

    assert_eq!(state.ai_notes.jobs[ID].generation, Some(generation));
    assert_eq!(state.ai_notes.jobs[ID].state, JobState::Queued);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
    assert_eq!(
        state.hex.notes_error.get(ID).copied(),
        Some("Summary queued. The notes worker could not start.")
    );
}

#[test]
fn busy_generate_failure_is_reconciled_after_the_claim_releases() {
    if isolated_api_test(
        "summary_admission::busy_generate_failure_is_reconciled_after_the_claim_releases",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    capture_summary(&mut state, ID)();
    let failure = receive_summary_failure(&state, ID);
    let root = core::state_dir();
    let claim = hold_job_claim();

    state.apply_event(failure);
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Making);
    assert!(state.hex.notes_error.is_empty());
    let (_, _, due) = state.deferred_notes_failures[ID];
    drop(claim);

    assert!(state.reconcile_failed_notes(due, &mut Tx::default()));
    assert!(state.deferred_notes_failures.is_empty());
    assert_eq!(state.live.as_ref().unwrap().phase, Phase::Paused);
    assert_eq!(
        meeting_parts::read(&root, ID).unwrap().unwrap().phase,
        meeting_parts::Phase::Paused
    );
    assert_eq!(notes::status(ID), None);
}

fn hold_job_claim() -> fs::File {
    let directory = core::state_dir().join("local/notes-jobs");
    fs::create_dir_all(&directory).unwrap();
    let claim = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(format!("{ID}.lock")))
        .unwrap();
    claim.lock().unwrap();
    claim
}

#[test]
fn skipped_generate_does_not_restore_a_suppressed_meeting() {
    if isolated_api_test(
        "summary_admission::skipped_generate_does_not_restore_a_suppressed_meeting",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    enable_app_notes(&mut state);
    let submit = capture_summary(&mut state, ID);
    suppress_meeting();
    submit();
    let reply = state
        .events_rx
        .try_iter()
        .find(|event| matches!(event, Event::Hex(Msg::NotesRequested { .. })))
        .unwrap();
    assert!(matches!(
        &reply,
        Event::Hex(Msg::NotesRequested {
            result: Ok(Some(Submission {
                admission: Admission::Skipped,
                ..
            })),
            ..
        })
    ));
    state.apply_event(reply);
    assert!(!state.pending_notes_submissions.contains_key(ID));
    assert!(state.hex.notes_error.is_empty());
    assert!(
        meeting_parts::read(&core::state_dir(), ID)
            .unwrap()
            .is_none()
    );
    assert_eq!(notes::status(ID), None);
    assert!(!state.ai_notes.jobs.contains_key(ID));
}

#[test]
fn catalog_admission_clears_wake_warning_on_retry() {
    if isolated_api_test("summary_admission::catalog_admission_clears_wake_warning_on_retry") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    let mut failure = catalog_request(&mut state, Request::MakeNotes);
    let Event::AiNotes {
        result: Ok(Completion::Requested(_, submission)),
        ..
    } = &mut failure
    else {
        panic!("expected a catalog admission receipt");
    };
    submission.wake = Err(io::Error::other("synthetic wake failure"));
    state.apply_event(failure);
    assert_eq!(
        state.hex.notes_error.get(ID).copied(),
        Some("Summary queued. The notes worker could not start.")
    );

    let retry = catalog_request(&mut state, Request::TryAgain);
    let expected = Admission::Existing(state.ai_notes.jobs[ID].generation.clone());
    assert_eq!(admission(&retry), &expected);
    assert!(matches!(
        &retry,
        Event::AiNotes {
            result: Ok(Completion::Requested(_, Submission { wake: Ok(()), .. })),
            ..
        }
    ));
    state
        .hex
        .notes_error
        .insert("200-2".into(), "Other warning.");
    state.apply_event(retry);
    assert_eq!(
        state.hex.notes_error,
        HashMap::from([("200-2".into(), "Other warning.")])
    );
    state.hex.notes_error.insert(ID.into(), "Another warning.");
    state.clear_deleted_live(&["200-2".to_owned()].into_iter().collect());
    assert_eq!(
        state.hex.notes_error,
        HashMap::from([(ID.into(), "Another warning.")])
    );
    assert!(HexState::default().notes_error.is_empty());
}

#[test]
fn catalog_admission_preserves_paused_save_warning() {
    if isolated_api_test("summary_admission::catalog_admission_preserves_paused_save_warning") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    let reply = catalog_request(&mut state, Request::MakeNotes);
    let warning = HashMap::from([(ID.into(), "Could not save paused meeting.")]);
    state.hex.notes_error = warning.clone();

    state.apply_event(reply);

    assert_eq!(state.ai_notes.jobs[ID].state, JobState::Queued);
    assert_eq!(state.hex.notes_error, warning);
}

fn edited_paused(state: &mut State) {
    use sidenote::core::summary_edits::{Field, Store};

    prepare();
    let root = core::state_dir();
    assert!(
        meeting_parts::pause_failed_submission(&root, ID, 2)
            .unwrap()
            .is_some()
    );
    let folder = meeting_parts::inputs(&root).join(ID);
    fs::write(
        folder.join("english-summary.json"),
        r#"{"title":"Project plan"}"#,
    )
    .unwrap();
    let store = Store::new(&root, &folder, ID);
    store
        .save(
            Field::Title,
            &store.current(Field::Title).unwrap(),
            "Updated plan",
        )
        .unwrap();
    enable_app_notes(state);
    state.select(ID, &mut Tx::default());
    assert!(state.parts_select());
}

#[test]
fn paused_write_again_asks_before_preparing() {
    if isolated_api_test("summary_admission::paused_write_again_asks_before_preparing") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    edited_paused(&mut state);
    let work = state.capture_live_work();
    let reply = catalog_request(&mut state, Request::TryAgain);
    state.apply_event(reply);
    assert!(state.ai_notes.regenerate_confirm.is_some());
    assert_eq!(
        meeting_parts::read(&core::state_dir(), ID)
            .unwrap()
            .unwrap()
            .phase,
        meeting_parts::Phase::Paused
    );
    assert!(work.try_recv().is_err());
    crate::ui::ai_notes::confirm_regenerate(&mut state);
    let reply = next_notes_reply(&state);
    state.apply_event(reply);
    work.try_recv().unwrap()();
    assert!(work.try_recv().is_err());
    assert_eq!(notes::status(ID), Some(JobState::Queued));
}

#[test]
fn automatic_generate_keeps_edits_without_prompting() {
    if isolated_api_test("summary_admission::automatic_generate_keeps_edits_without_prompting") {
        return;
    }
    let (_api, mut state) = summary_fixture();
    edited_paused(&mut state);
    let work = state.capture_live_work();
    state.meeting_generate_from(ID, crate::ui::hex::StopSource::Automatic);
    work.try_recv().unwrap()();
    let reply = state
        .events_rx
        .try_iter()
        .find(|event| matches!(event, Event::Hex(Msg::NotesRequested { .. })))
        .unwrap();
    state.apply_event(reply);
    assert!(state.ai_notes.regenerate_confirm.is_none());
    assert_eq!(notes::status(ID), Some(JobState::NeedsClick));
}
