use super::*;
use crate::ui::live::{self, Phase};
use sidenote::core::{self, meeting_parts};

fn report(
    api: &Fixture,
    state: &mut State,
    phase: &'static str,
    id: Option<&'static str>,
) -> StatusSample {
    {
        let mut data = api.data.lock().unwrap();
        data.meeting_state = Some(phase);
        data.id = id;
    }
    sample_status(|| state.hex.engine.status_for_command())
}

fn pending_start(state: &mut State) -> (u64, String) {
    let (recording, id) = state.test_pending_start();
    let live = state.live.as_ref().expect("pending start live page");
    assert_eq!(live.phase, Phase::Starting);
    assert_eq!(
        live.session.as_ref().map(|meeting| meeting.id.as_str()),
        Some(id.as_str())
    );
    (recording, id)
}

fn failed_start_waiting_for_reply(state: &mut State) -> u64 {
    let (recording, meeting) = pending_start(state);
    let sequence = u64::MAX;
    state.hex.start_command = Some(StartCommand {
        resume: false,
        sequence,
        action: None,
        recording: Some(recording),
        meeting: Some(meeting),
        retired: false,
    });
    state.hex.record_busy = true;
    state.parts_start_failed();
    assert!(
        state
            .hex
            .start_command
            .as_ref()
            .is_some_and(|command| command.sequence == sequence && command.retired)
    );
    assert!(!state.hex.record_busy);
    sequence
}

fn save_paused_meeting(id: &str) {
    let root = core::state_dir();
    let folder = core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        r#"{"status":"complete","created_at_ms":100,"duration_ms":1000}"#,
    )
    .unwrap();
    let meeting = meeting_parts::Meeting {
        id: id.to_owned(),
        phase: meeting_parts::Phase::Paused,
        parts: vec![meeting_parts::Part {
            id: id.to_owned(),
            started_ms: 100,
            duration_ms: 1000,
        }],
        ..Default::default()
    };
    meeting.save(&root).unwrap();
}

#[test]
fn accepted_start_does_not_count_in_flight_idle_as_terminal() {
    if isolated_api_test(
        "start_resolution::accepted_start_does_not_count_in_flight_idle_as_terminal",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let (recording, meeting) = pending_start(&mut state);
    let requested_at = Instant::now() - Duration::from_millis(1);
    state.hex.start_observation = Some(StartObservation {
        requested_at,
        recording_seen: false,
        resolved: None,
    });
    state.hex.start_command = Some(StartCommand {
        resume: false,
        sequence: 1,
        action: None,
        recording: Some(recording),
        meeting: Some(meeting),
        retired: false,
    });
    state.hex.record_busy = true;

    let in_flight_idle = report(&api, &mut state, "idle", None);
    let idle_sent = in_flight_idle.0;
    assert!(state.hex.start_command.is_some());

    thread::sleep(Duration::from_millis(2));
    state.hex_apply(Msg::StartDone(1, StartOutcome::Accepted));
    assert!(state.hex.start_command.is_none());
    let start = state.hex.start_observation.as_ref().unwrap();
    let resolved_at = start.resolved.unwrap().0;
    assert!(idle_sent > requested_at);
    assert!(idle_sent < resolved_at);
    state.hex_apply(Msg::ObservedStatus(in_flight_idle));
    assert!(!state.hex_expire_start());

    state.live.as_mut().unwrap().began -= live::START_WAIT + Duration::from_secs(1);
    assert!(state.hex_expire_start());
    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
}

#[test]
fn resume_refuses_while_failed_start_reply_is_outstanding() {
    if isolated_api_test("start_resolution::resume_refuses_while_failed_start_reply_is_outstanding")
    {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let sequence = failed_start_waiting_for_reply(&mut state);
    let other = "200-2";
    save_paused_meeting(other);
    state.selected = Some(other.to_owned());
    state.hex.error = None;

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.meeting_resume();
    sidenote::recorder::set_native_ready_for_tests(None);

    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
    assert_eq!(
        state
            .hex
            .start_command
            .as_ref()
            .map(|command| (command.sequence, command.retired)),
        Some((sequence, true))
    );
    let saved = meeting_parts::read(&core::state_dir(), other)
        .unwrap()
        .expect("saved meeting");
    assert_eq!(saved.pending_start_ms, None);
    assert_ne!(
        live::derive(&state, Some(other)).state,
        live::MeetingState::Starting
    );
}

#[test]
fn resume_starts_after_retired_start_reply_arrives() {
    if isolated_api_test("start_resolution::resume_starts_after_retired_start_reply_arrives") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let sequence = failed_start_waiting_for_reply(&mut state);
    let other = "200-2";
    save_paused_meeting(other);
    state.selected = Some(other.to_owned());
    state.hex.error = None;

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.meeting_resume();
    sidenote::recorder::set_native_ready_for_tests(None);
    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
    assert!(state.hex.retry_start.is_none());

    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged));
    assert!(state.hex.start_command.is_none());
    assert_eq!(state.hex.error, None);

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.meeting_resume();
    sidenote::recorder::set_native_ready_for_tests(None);

    let saved = meeting_parts::read(&core::state_dir(), other)
        .unwrap()
        .expect("saved meeting");
    assert!(saved.pending_start_ms.is_some());
    assert!(
        state
            .hex
            .start_command
            .as_ref()
            .is_some_and(|command| !command.retired && command.sequence != sequence)
    );
}

#[test]
fn new_note_refuses_while_failed_start_reply_is_outstanding() {
    if isolated_api_test(
        "start_resolution::new_note_refuses_while_failed_start_reply_is_outstanding",
    ) {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let sequence = failed_start_waiting_for_reply(&mut state);
    let before = meeting_parts::list(&core::state_dir()).unwrap().len();
    state.hex.error = None;

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.new_meeting();
    sidenote::recorder::set_native_ready_for_tests(None);

    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
    assert_eq!(
        state
            .hex
            .start_command
            .as_ref()
            .map(|command| (command.sequence, command.retired)),
        Some((sequence, true))
    );
    assert_eq!(
        meeting_parts::list(&core::state_dir()).unwrap().len(),
        before
    );
    assert!(state.live.as_ref().is_none_or(|live| live.start_failed));
}

#[test]
fn new_note_starts_after_retired_start_reply_arrives() {
    if isolated_api_test("start_resolution::new_note_starts_after_retired_start_reply_arrives") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let sequence = failed_start_waiting_for_reply(&mut state);

    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged));
    assert!(state.hex.start_command.is_none());

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.new_meeting();
    sidenote::recorder::set_native_ready_for_tests(None);

    assert!(state.live.as_ref().is_some_and(|live| {
        live.phase == Phase::Starting
            && live
                .session
                .as_ref()
                .is_some_and(|meeting| meeting.pending_start_ms.is_some())
    }));
    assert!(
        state
            .hex
            .start_command
            .as_ref()
            .is_some_and(|command| !command.retired && command.sequence != sequence)
    );
}

#[test]
fn retired_start_reply_keeps_retry_start_error() {
    if isolated_api_test("start_resolution::retired_start_reply_keeps_retry_start_error") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let sequence = failed_start_waiting_for_reply(&mut state);
    state.hex.retry_start = Some(START_CONFIRMATION_MISSING);
    state.hex.error = Some(START_CONFIRMATION_MISSING);

    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged));

    assert!(state.hex.start_command.is_none());
    assert_eq!(state.hex.retry_start, Some(START_CONFIRMATION_MISSING));
    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
}

#[test]
fn retired_start_reply_keeps_other_error() {
    if isolated_api_test("start_resolution::retired_start_reply_keeps_other_error") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let sequence = failed_start_waiting_for_reply(&mut state);
    state.hex.retry_start = None;
    state.hex.error = Some(START_NOT_CONFIRMED);

    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged));

    assert!(state.hex.start_command.is_none());
    assert_eq!(state.hex.error, Some(START_NOT_CONFIRMED));
}

fn empty_failed_start(state: &mut State) -> String {
    let (_recording, id) = pending_start(state);
    state.hex_retire_start(START_CONFIRMATION_MISSING);
    id
}

#[test]
fn empty_failed_start_stays_open_without_recording_state() {
    if isolated_api_test("start_resolution::empty_failed_start_stays_open_without_recording_state")
    {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let id = empty_failed_start(&mut state);
    let root = core::state_dir();

    assert!(state.live_open);
    let live = state.live.as_ref().expect("failed start page kept open");
    assert!(live.start_failed);
    let session = live.session.as_ref().expect("session kept on page");
    assert_eq!(session.id, id);
    assert_eq!(session.pending_start_ms, None);
    assert!(session.is_empty());
    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
    assert_eq!(state.hex.retry_start, Some(START_CONFIRMATION_MISSING));
    assert_eq!(
        live::RecordingStatus::for_live(&state, state.live.as_ref()),
        live::RecordingStatus::StartFailed
    );
    assert_eq!(
        live::derive(&state, Some(&id)).state,
        live::MeetingState::Idle
    );
    assert!(!state.pending_recording_start());
    assert!(state.live_install_blocker().is_none());

    let saved = meeting_parts::read(&root, &id)
        .unwrap()
        .expect("saved unfinished record");
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.phase, meeting_parts::Phase::Paused);
    assert!(saved.is_empty());
}

#[test]
fn empty_failed_start_keeps_page_open_through_typing_save_and_close() {
    if isolated_api_test(
        "start_resolution::empty_failed_start_keeps_page_open_through_typing_save_and_close",
    ) {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let id = empty_failed_start(&mut state);
    let root = core::state_dir();
    let folder = meeting_parts::inputs(&root).join(&id);
    let work = state.capture_live_work();

    state.live_notes.text = "First line".into();
    state.live_flush();
    work.try_recv().expect("first note save")();
    state.live_tick();
    assert!(state.live_open);
    let live = state.live.as_ref().expect("page kept open after autosave");
    assert!(live.start_failed);
    assert_eq!(live.saving, live::Saving::Saved);
    assert_eq!(core::live::read_notes(&folder), "First line");

    state.live_notes.text = "First line\nSecond line".into();
    state.live_flush();
    work.try_recv().expect("second note save")();
    state.live_tick();
    assert!(state.live_open);
    assert_eq!(core::live::read_notes(&folder), "First line\nSecond line");

    state.live_writer = None;
    drop(work);
    assert!(state.live_close());
    assert!(state.live.is_none());
    assert!(!state.live_open);
    let saved = meeting_parts::read(&root, &id)
        .unwrap()
        .expect("ended note record");
    assert_eq!(saved.phase, meeting_parts::Phase::Ended);
    assert_eq!(core::live::read_notes(&folder), "First line\nSecond line");
}

#[test]
fn empty_failed_start_close_without_typing_leaves_nothing() {
    if isolated_api_test("start_resolution::empty_failed_start_close_without_typing_leaves_nothing")
    {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let id = empty_failed_start(&mut state);
    let root = core::state_dir();
    let folder = meeting_parts::inputs(&root).join(&id);

    assert!(state.live_close());
    assert!(state.live.is_none());
    assert!(!state.live_open);
    assert!(meeting_parts::read(&root, &id).unwrap().is_none());
    assert!(!folder.exists());
}

#[test]
fn empty_failed_start_type_delete_all_stays_open_and_close_leaves_nothing() {
    if isolated_api_test(
        "start_resolution::empty_failed_start_type_delete_all_stays_open_and_close_leaves_nothing",
    ) {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let id = empty_failed_start(&mut state);
    let root = core::state_dir();
    let folder = meeting_parts::inputs(&root).join(&id);
    let work = state.capture_live_work();

    state.live_notes.text = "a".into();
    state.live_flush();
    work.try_recv().expect("draft save")();
    state.live_tick();
    assert!(state.live_open);

    state.live_notes.text.clear();
    state.live_flush();
    work.try_recv().expect("cleared draft save")();
    state.live_tick();
    assert!(state.live_open);
    assert!(state.live.as_ref().is_some_and(|live| live.start_failed));

    state.live_writer = None;
    drop(work);
    assert!(state.live_close());
    assert!(state.live.is_none());
    assert!(!state.live_open);
    assert!(meeting_parts::read(&root, &id).unwrap().is_none());
    assert!(!folder.exists());
}

#[test]
fn empty_failed_start_relaunch_cleans_up_empty_and_keeps_saved_notes() {
    if isolated_api_test(
        "start_resolution::empty_failed_start_relaunch_cleans_up_empty_and_keeps_saved_notes",
    ) {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let empty_id = empty_failed_start(&mut state);
    let root = core::state_dir();
    let empty_folder = meeting_parts::inputs(&root).join(&empty_id);

    state.live = None;
    state.live_open = false;
    state.hex.parts_restore_checked = false;
    state.parts_sync();
    assert!(state.live.is_none());
    assert!(!state.live_open);
    assert!(meeting_parts::read(&root, &empty_id).unwrap().is_none());
    assert!(!empty_folder.exists());

    let saved_id = empty_failed_start(&mut state);
    let saved_folder = meeting_parts::inputs(&root).join(&saved_id);
    let work = state.capture_live_work();
    state.live_notes.text = "Saved before crash".into();
    state.live_flush();
    work.try_recv().expect("saved draft before crash")();
    state.live_tick();

    state.live_writer = None;
    drop(work);
    state.live = None;
    state.live_open = false;
    state.hex.parts_restore_checked = false;
    state.parts_sync();
    assert!(state.live.is_none());
    assert!(!state.live_open);
    let saved = meeting_parts::read(&root, &saved_id)
        .unwrap()
        .expect("saved note record preserved on relaunch");
    assert_eq!(saved.phase, meeting_parts::Phase::Ended);
    assert_eq!(core::live::read_notes(&saved_folder), "Saved before crash");
    assert_ne!(
        live::derive(&state, Some(&saved_id)).state,
        live::MeetingState::Starting
    );
}

#[test]
fn empty_failed_start_retry_reuses_same_recording() {
    if isolated_api_test("start_resolution::empty_failed_start_retry_reuses_same_recording") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let id = empty_failed_start(&mut state);
    let root = core::state_dir();

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    crate::ui::hex::retry_failed_start(&mut state);
    sidenote::recorder::set_native_ready_for_tests(None);

    assert!(
        meeting_parts::read(&root, &id)
            .unwrap()
            .is_some_and(|meeting| meeting.pending_start_ms.is_some())
    );
    assert!(state.live_open);
    assert!(state.live.as_ref().is_some_and(|live| {
        live.phase == Phase::Starting
            && !live.start_failed
            && live
                .session
                .as_ref()
                .is_some_and(|meeting| meeting.id == id && meeting.pending_start_ms.is_some())
    }));
}

#[test]
fn failed_start_stays_open_after_a_retried_retirement_error() {
    if isolated_api_test(
        "start_resolution::failed_start_stays_open_after_a_retried_retirement_error",
    ) {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (_recording, id) = pending_start(&mut state);
    let root = core::state_dir();
    let folder = meeting_parts::inputs(&root).join(&id);
    let record = root.join("local/meeting-parts").join(format!("{id}.json"));
    let backup = record.with_extension("backup");
    std::fs::rename(&record, &backup).unwrap();
    std::fs::write(&record, "unreadable").unwrap();
    state.hex_retire_start(START_CONFIRMATION_MISSING);
    assert!(state.parts_has_failed_retirement());
    std::fs::rename(&backup, &record).unwrap();

    let work = state.capture_live_work();
    state.live_notes.text = "Still writing".into();
    state.live_flush();
    work.try_recv().expect("note save after the error")();
    state.live_tick();

    assert!(state.live_open);
    let live = state.live.as_ref().expect("page kept open after the retry");
    assert!(live.start_failed);
    assert!(!state.parts_has_failed_retirement());
    assert_eq!(state.live_notes.text, "Still writing");
    assert_eq!(core::live::read_notes(&folder), "Still writing");
    let saved = meeting_parts::read(&root, &id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.phase, meeting_parts::Phase::Paused);
}

#[test]
fn restored_failed_start_closes_after_its_edit_is_saved() {
    if isolated_api_test("start_resolution::restored_failed_start_closes_after_its_edit_is_saved") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (_recording, id) = pending_start(&mut state);
    let root = core::state_dir();
    let folder = meeting_parts::inputs(&root).join(&id);
    let work = state.capture_live_work();
    state.live.as_mut().unwrap().phase = Phase::Paused;
    state.live_notes.text = "Edited after restart".into();

    state.parts_start_failed();
    assert!(state.live_open);
    work.try_recv().expect("restored note save")();
    state.live_tick();

    assert!(state.live.is_none());
    assert!(!state.live_open);
    let saved = meeting_parts::read(&root, &id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(saved.phase, meeting_parts::Phase::Ended);
    assert_eq!(core::live::read_notes(&folder), "Edited after restart");
}
