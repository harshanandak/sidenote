use super::*;
use crate::ui::ai_notes::Completion;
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
fn suppressed_catalog_request_shows_that_the_summary_was_not_queued() {
    if isolated_api_test(
        "summary_admission::suppressed_catalog_request_shows_that_the_summary_was_not_queued",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    suppress_meeting();
    let reply = catalog_request(&mut state, Request::MakeNotes);
    assert_eq!(admission(&reply), &Admission::Skipped);

    state.apply_event(reply);

    assert_eq!(notes::status(ID), None);
    assert!(!state.ai_notes.jobs.contains_key(ID));
    assert_eq!(
        state.hex.notes_error,
        Some((ID.into(), "The meeting summary was not queued."))
    );
}

#[test]
fn skipped_catalog_reply_replaces_another_meetings_warning() {
    if isolated_api_test(
        "summary_admission::skipped_catalog_reply_replaces_another_meetings_warning",
    ) {
        return;
    }
    let (_api, mut state) = summary_fixture();
    prepare();
    enable_app_notes(&mut state);
    suppress_meeting();
    let reply = catalog_request(&mut state, Request::MakeNotes);
    assert_eq!(admission(&reply), &Admission::Skipped);
    state.hex.notes_error = Some(("200-2".into(), "Previous summary warning."));

    state.apply_event(reply);

    assert_eq!(
        state.hex.notes_error,
        Some((ID.into(), "The meeting summary was not queued."))
    );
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
        state.hex.notes_error,
        Some((
            ID.into(),
            "Summary queued. The notes worker could not start."
        ))
    );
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
        state.hex.notes_error,
        Some((
            ID.into(),
            "Summary queued. The notes worker could not start."
        ))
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
    state.apply_event(retry);
    assert_eq!(state.hex.notes_error, None);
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
    let warning = Some((ID.into(), "Could not save paused meeting."));
    state.hex.notes_error = warning.clone();

    state.apply_event(reply);

    assert_eq!(state.ai_notes.jobs[ID].state, JobState::Queued);
    assert_eq!(state.hex.notes_error, warning);
}
