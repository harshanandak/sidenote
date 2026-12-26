use super::*;
use crate::ui::live::{Phase, Saving};
use sidenote::core::{self, meeting_parts};

fn failed_start(state: &mut State) -> (u64, String) {
    let (recording, id) = state.test_pending_start();
    state.hex_retire_start(START_CONFIRMATION_MISSING);
    let live = state.live.as_ref().expect("failed start live page");
    assert!(live.start_failed);
    (recording, id)
}

fn retry_with_native_ready(state: &mut State) {
    sidenote::recorder::set_native_ready_for_tests(Some(true));
    crate::ui::hex::retry_failed_start(state);
    sidenote::recorder::set_native_ready_for_tests(None);
}

fn apply_failed_start_reply(state: &mut State, sequence: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = state
            .events_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("failed start reply");
        if let Event::Hex(Msg::StartDone(reply, outcome)) = event {
            assert_eq!(reply, sequence);
            assert!(matches!(outcome, StartOutcome::Failed { .. }));
            state.hex_apply(Msg::StartDone(reply, outcome));
            return;
        }
    }
}

#[test]
fn typed_text_and_id_kept_after_retry() {
    if isolated_api_test("retry_same_note::typed_text_and_id_kept_after_retry") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (first_recording, id) = failed_start(&mut state);
    let root = core::state_dir();
    let folder = meeting_parts::inputs(&root).join(&id);
    state
        .live
        .as_ref()
        .unwrap()
        .test_set_quick_title("Quarterly planning");
    state.live_notes.text = "Notes before retry".into();

    retry_with_native_ready(&mut state);

    assert!(state.live_open);
    let live = state.live.as_ref().expect("same live page open");
    assert_eq!(live.phase, Phase::Starting);
    assert!(!live.start_failed);
    assert_ne!(live.recording_id, first_recording);
    assert_eq!(state.live_notes.text, "Notes before retry");
    assert_eq!(live.quick_title().as_deref(), Some("Quarterly planning"));
    assert_eq!(
        live.session.as_ref().map(|meeting| meeting.id.as_str()),
        Some(id.as_str())
    );
    assert_eq!(core::live::read_notes(&folder), "Notes before retry");
}

#[test]
fn saved_record_pending_again_and_only_one_meeting_on_disk() {
    if isolated_api_test("retry_same_note::saved_record_pending_again_and_only_one_meeting_on_disk")
    {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (_recording, id) = failed_start(&mut state);
    let root = core::state_dir();
    state.live_notes.text = "Keep this note".into();

    retry_with_native_ready(&mut state);

    let all = meeting_parts::list(&root).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, id);
    assert!(all[0].pending_start_ms.is_some());
    assert_eq!(all[0].pending_start_id, None);
}

#[test]
fn second_failure_keeps_text_and_allows_third_try() {
    if isolated_api_test("retry_same_note::second_failure_keeps_text_and_allows_third_try") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (first_recording, id) = failed_start(&mut state);
    let root = core::state_dir();
    state.live_notes.text = "Typed across retries".into();
    let fake = Fixture::use_fake_native(&mut state);
    let (arrived, release) = fake.hold_start();

    retry_with_native_ready(&mut state);
    arrived
        .recv_timeout(Duration::from_secs(5))
        .expect("second start reached the recorder");
    let second_recording = state.live.as_ref().unwrap().recording_id;
    let second_sequence = state.hex.start_command.as_ref().unwrap().sequence;
    assert_ne!(second_recording, first_recording);

    state.hex_retire_start(START_CONFIRMATION_MISSING);
    drop(release);
    apply_failed_start_reply(&mut state, second_sequence);

    let failed_again = state.live.as_ref().unwrap();
    assert!(failed_again.start_failed);
    assert_eq!(state.live_notes.text, "Typed across retries");
    assert_eq!(
        meeting_parts::read(&root, &id)
            .unwrap()
            .unwrap()
            .pending_start_ms,
        None
    );

    retry_with_native_ready(&mut state);

    let live = state.live.as_ref().unwrap();
    let third_sequence = state.hex.start_command.as_ref().unwrap().sequence;
    assert_eq!(live.phase, Phase::Starting);
    assert!(!live.start_failed);
    assert_ne!(live.recording_id, second_recording);
    assert_ne!(third_sequence, second_sequence);
    assert_eq!(state.live_notes.text, "Typed across retries");
    assert_eq!(
        live.session.as_ref().map(|meeting| meeting.id.as_str()),
        Some(id.as_str())
    );
    assert!(
        meeting_parts::read(&root, &id)
            .unwrap()
            .unwrap()
            .pending_start_ms
            .is_some()
    );
}

#[test]
fn late_reply_of_first_start_ignored() {
    if isolated_api_test("retry_same_note::late_reply_of_first_start_ignored") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (first_recording, id) = state.test_pending_start();
    let first_sequence = u64::MAX - 1;
    state.hex.start_command = Some(StartCommand {
        resume: false,
        sequence: first_sequence,
        action: None,
        recording: Some(first_recording),
        meeting: Some(id.clone()),
        retired: false,
    });
    state.hex.record_busy = true;
    state.parts_start_failed();

    retry_with_native_ready(&mut state);
    assert_eq!(state.hex.error, Some(START_CONFIRMATION_MISSING));
    assert!(state.live.as_ref().unwrap().start_failed);

    state.hex_apply(Msg::StartDone(first_sequence, StartOutcome::Unchanged));
    assert!(state.hex.start_command.is_none());

    retry_with_native_ready(&mut state);
    let second_recording = state.live.as_ref().unwrap().recording_id;
    let second_sequence = state.hex.start_command.as_ref().unwrap().sequence;
    assert_ne!(second_recording, first_recording);
    assert_ne!(second_sequence, first_sequence);

    state.hex_apply(Msg::StartDone(
        first_sequence,
        StartOutcome::Failed {
            kind: StartFailure::Busy,
            error: HexError::Failed {
                code: None,
                stderr_summary: "stale failure",
            },
        },
    ));

    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Starting);
    assert!(!live.start_failed);
    assert_eq!(
        state.hex.start_command.as_ref().map(|command| (
            command.sequence,
            command.retired,
            command.recording
        )),
        Some((second_sequence, false, Some(second_recording)))
    );
}

#[test]
fn failed_save_blocks_start_and_keeps_text() {
    if isolated_api_test("retry_same_note::failed_save_blocks_start_and_keeps_text") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (_recording, id) = failed_start(&mut state);
    let root = core::state_dir();
    let folder = meeting_parts::inputs(&root).join(&id);
    std::fs::create_dir_all(folder.join(core::live::NOTES_FILE)).unwrap();
    state.live_notes.text = "Unsaved text".into();

    retry_with_native_ready(&mut state);

    assert!(state.hex.start_command.is_none());
    let live = state.live.as_ref().unwrap();
    assert!(live.start_failed);
    assert_eq!(state.live_notes.text, "Unsaved text");
    assert!(matches!(live.saving, Saving::Failed(_)));
    assert_eq!(
        meeting_parts::read(&root, &id)
            .unwrap()
            .unwrap()
            .pending_start_ms,
        None
    );
}

#[test]
fn empty_failed_note_reused() {
    if isolated_api_test("retry_same_note::empty_failed_note_reused") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (_recording, id) = failed_start(&mut state);
    let root = core::state_dir();

    retry_with_native_ready(&mut state);

    let all = meeting_parts::list(&root).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, id);
    assert!(all[0].pending_start_ms.is_some());
    let live = state.live.as_ref().unwrap();
    assert_eq!(live.phase, Phase::Starting);
    assert!(!live.start_failed);
}

#[test]
fn double_press_starts_once() {
    if isolated_api_test("retry_same_note::double_press_starts_once") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (_recording, id) = failed_start(&mut state);
    let root = core::state_dir();

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    crate::ui::hex::retry_failed_start(&mut state);
    let first_sequence = state.hex.start_command.as_ref().unwrap().sequence;
    let first_recording = state.live.as_ref().unwrap().recording_id;
    crate::ui::hex::retry_failed_start(&mut state);
    sidenote::recorder::set_native_ready_for_tests(None);

    assert_eq!(
        state.hex.start_command.as_ref().unwrap().sequence,
        first_sequence
    );
    assert_eq!(state.live.as_ref().unwrap().recording_id, first_recording);
    let all = meeting_parts::list(&root).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, id);
}

#[test]
fn new_note_still_opens_a_new_one() {
    if isolated_api_test("retry_same_note::new_note_still_opens_a_new_one") {
        return;
    }
    let (_api, mut state, _) = Fixture::start_idle();
    let (_recording, old_id) = failed_start(&mut state);
    let root = core::state_dir();
    let work = state.capture_live_work();
    state.live_notes.text = "First note".into();
    state.live_flush();
    work.try_recv().expect("save first note")();
    state.live_tick();
    assert_eq!(state.live.as_ref().unwrap().saving, Saving::Saved);

    sidenote::recorder::set_native_ready_for_tests(Some(true));
    state.new_meeting();
    sidenote::recorder::set_native_ready_for_tests(None);

    let live = state.live.as_ref().unwrap();
    let new_id = live.session.as_ref().unwrap().id.clone();
    assert_ne!(new_id, old_id);
    assert_eq!(live.phase, Phase::Starting);
    assert!(!live.start_failed);
    assert!(state.live_notes.text.is_empty());
    assert!(meeting_parts::read(&root, &old_id).unwrap().is_some());
}
