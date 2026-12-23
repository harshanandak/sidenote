use super::*;
use crate::ui::live::{self, Phase, RecordingStatus};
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

fn recording_manifest(id: &str, status: &str, created_at_ms: i64) {
    let folder = core::meetings_dir().join(id);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("manifest.json"),
        json!({
            "id": id,
            "status": status,
            "created_at_ms": created_at_ms,
            "duration_ms": 1000,
        })
        .to_string(),
    )
    .unwrap();
}

fn pending_command(state: &mut State, sequence: u64) -> (u64, String) {
    let (recording, id) = pending_start(state);
    state.hex.start_observation = Some(StartObservation {
        requested_at: Instant::now() - Duration::from_millis(1),
        recording_seen: false,
        resolved: None,
    });
    state.hex.start_command = Some(StartCommand {
        sequence,
        action: None,
        recording: Some(recording),
        meeting: Some(id.clone()),
        retired: false,
    });
    state.hex.record_busy = true;
    (sequence, id)
}

fn assert_empty_start_failed(state: &State, id: &str, message: &'static str) {
    assert!(!state.pending_recording_start());
    assert_eq!(state.hex.error, Some(message));
    let live = state.live.as_ref().expect("failed start page kept open");
    assert!(live.start_failed);
    let session = live.session.as_ref().expect("failed start session");
    assert_eq!(session.id, id);
    assert_eq!(session.pending_start_ms, None);
    assert!(session.parts.is_empty());
    assert_eq!(
        RecordingStatus::for_live(state, state.live.as_ref()),
        RecordingStatus::StartFailed
    );
    assert_eq!(
        live::derive(state, Some(id)).state,
        live::MeetingState::Idle
    );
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
fn empty_failed_start_retry_starts_new_recording() {
    if isolated_api_test("start_resolution::empty_failed_start_retry_starts_new_recording") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let id = empty_failed_start(&mut state);
    let root = core::state_dir();

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    crate::ui::hex::retry_failed_start(&mut state);
    sidenote::recorder::set_native_ready_for_tests(None);

    assert!(meeting_parts::read(&root, &id).unwrap().is_none());
    assert!(state.live_open);
    assert!(state.live.as_ref().is_some_and(|live| {
        live.phase == Phase::Starting
            && !live.start_failed
            && live
                .session
                .as_ref()
                .is_some_and(|meeting| meeting.id != id && meeting.pending_start_ms.is_some())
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

#[test]
fn unchanged_start_with_running_recording_retires_without_claiming_it() {
    if isolated_api_test(
        "start_resolution::unchanged_start_with_running_recording_retires_without_claiming_it",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let (sequence, meeting) = pending_command(&mut state, 910);
    let pending = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .and_then(|m| m.pending_start_ms)
        .unwrap();
    recording_manifest("900-9", "recording", pending + 1);
    state.live_notes.text = "Notes typed while Start waited".into();
    let running = report(&api, &mut state, "recording", Some("900-9"));
    state.hex_apply(Msg::ObservedStatus(running));
    assert!(state.hex_fresh_recording());
    assert!(
        state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|m| m.parts.is_empty())
    );

    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged));

    assert_empty_start_failed(&state, &meeting, START_NOT_CONFIRMED);
    assert_eq!(state.live_notes.text, "Notes typed while Start waited");
    assert_eq!(recording_id(&state).as_deref(), Some("900-9"));
    api.assert_stops(0);
}

fn dispatch_failed_while_recording(id: Option<&'static str>) {
    let (api, mut state, _) = Fixture::start_idle();
    let (sequence, meeting) = pending_command(&mut state, 911);
    let pending = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .and_then(|m| m.pending_start_ms)
        .unwrap();
    if let Some(part) = id {
        recording_manifest(part, "recording", pending + 1);
    }
    state.live_notes.text = "Notes typed before dispatch failed".into();
    let running = report(&api, &mut state, "recording", id);
    state.hex_apply(Msg::ObservedStatus(running));
    assert!(state.hex_fresh_recording());

    assert!(!state.hex_queue_record_command(RecordCommand::Start(sequence), |_| false));

    assert_empty_start_failed(
        &state,
        &meeting,
        "Could not start the built-in recording command.",
    );
    assert_eq!(state.live_notes.text, "Notes typed before dispatch failed");
    assert!(
        state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .is_some_and(|m| m.parts.is_empty())
    );
    api.assert_stops(0);
}

#[test]
fn failed_start_dispatch_with_recording_id_retires_without_claiming_it() {
    if isolated_api_test(
        "start_resolution::failed_start_dispatch_with_recording_id_retires_without_claiming_it",
    ) {
        return;
    }
    dispatch_failed_while_recording(Some("901-9"));
}

#[test]
fn failed_start_dispatch_without_recording_id_retires_without_claiming_it() {
    if isolated_api_test(
        "start_resolution::failed_start_dispatch_without_recording_id_retires_without_claiming_it",
    ) {
        return;
    }
    dispatch_failed_while_recording(None);
}

#[test]
fn unchanged_start_with_cached_idle_never_adopts_direct_hex_recording() {
    if isolated_api_test(
        "start_resolution::unchanged_start_with_cached_idle_never_adopts_direct_hex_recording",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    let (sequence, meeting) = pending_command(&mut state, 885);
    let pending = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .and_then(|m| m.pending_start_ms)
        .unwrap();
    let idle = report(&api, &mut state, "idle", None);
    state.hex_apply(Msg::ObservedStatus(idle));

    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Unchanged));
    recording_manifest("500-5", "recording", pending + 1);
    thread::sleep(Duration::from_millis(2));
    let direct = report(&api, &mut state, "recording", None);
    state.hex_apply(Msg::ObservedStatus(direct));

    let session = state
        .live
        .as_ref()
        .and_then(|live| live.session.as_ref())
        .expect("meeting session");
    assert_eq!(session.id, meeting);
    assert!(session.parts.is_empty());
    api.assert_stops(0);
}

#[test]
fn idless_resume_does_not_attach_replacement_after_first_recording_stops() {
    if isolated_api_test(
        "start_resolution::idless_resume_does_not_attach_replacement_after_first_recording_stops",
    ) {
        return;
    }
    let (api, mut state, _) = Fixture::start_idle();
    save_paused_meeting("100-1");
    state.hex.parts_restore_checked = false;
    state.parts_sync();
    assert_eq!(
        state
            .live
            .as_ref()
            .and_then(|live| live.session.as_ref())
            .map(|m| (m.id.as_str(), m.parts.len())),
        Some(("100-1", 1))
    );
    let since = chrono::Utc::now().timestamp_millis();
    {
        let live = state.live.as_mut().unwrap();
        live.phase = Phase::Paused;
        live.began = Instant::now();
        let meeting = live.session.as_mut().unwrap();
        meeting.pending_start_ms = Some(since);
        meeting.save(&core::state_dir()).unwrap();
    }
    let recording = state.live.as_ref().unwrap().recording_id;
    let sequence = 884;
    state.hex.start_observation = Some(StartObservation {
        requested_at: Instant::now() - Duration::from_millis(1),
        recording_seen: false,
        resolved: None,
    });
    state.hex.start_command = Some(StartCommand {
        sequence,
        action: None,
        recording: Some(recording),
        meeting: Some("100-1".into()),
        retired: false,
    });
    state.hex.record_busy = true;
    recording_manifest("300-3", "complete", since + 1_000);
    recording_manifest("400-4", "recording", since + 2_000);

    state.hex_apply(Msg::StartDone(sequence, StartOutcome::Accepted));
    thread::sleep(Duration::from_millis(2));
    let replacement = report(&api, &mut state, "recording", None);
    state.hex_apply(Msg::ObservedStatus(replacement));

    let saved = meeting_parts::read(&core::state_dir(), "100-1")
        .unwrap()
        .expect("paused meeting");
    assert_eq!(saved.parts.len(), 1);
    assert_eq!(saved.parts[0].id, "100-1");
    assert_ne!(saved.parts.last().unwrap().id, "400-4");
    api.assert_stops(0);
}

#[test]
fn restored_expired_start_retires_while_hex_is_closed() {
    if isolated_api_test("start_resolution::restored_expired_start_retires_while_hex_is_closed") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let root = core::state_dir();
    let since = chrono::Utc::now().timestamp_millis() - 26_000;
    let pending = meeting_parts::Meeting::pending(&root, since).unwrap();
    let folder = meeting_parts::inputs(&root).join(&pending.id);
    let draft = "Draft notes from the interrupted start";
    core::live::write_notes(&folder, draft).unwrap();
    state.hex.parts_restore_checked = false;

    let closed = sample_status(|| Err(HexError::HexNotRunning));
    state.hex_apply(Msg::ObservedStatus(closed));
    let second = sample_status(|| Err(HexError::HexNotRunning));
    state.hex_apply(Msg::ObservedStatus(second));

    assert!(!state.pending_recording_start());
    let saved = meeting_parts::read(&root, &pending.id).unwrap().unwrap();
    assert_eq!(saved.pending_start_ms, None);
    assert_eq!(core::live::read_notes(&folder), draft);
}
